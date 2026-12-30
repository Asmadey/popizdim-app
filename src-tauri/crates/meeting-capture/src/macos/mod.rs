pub mod capture;
pub mod m4a;
pub mod permission;
pub mod processes;
pub mod recorder;

use objc2::runtime::AnyClass;
use objc2_foundation::{NSOperatingSystemVersion, NSProcessInfo};
use std::ffi::{c_void, CStr};

/// Looks a function up at run time: the ones newer than the oldest supported macOS must not be
/// linked, or the app would not launch there.
pub fn symbol(name: &CStr) -> Option<*mut c_void> {
    // SAFETY: the name is a valid C string.
    let address = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!address.is_null()).then_some(address)
}

pub fn supported() -> bool {
    let version = NSOperatingSystemVersion {
        majorVersion: 14,
        minorVersion: 2,
        patchVersion: 0,
    };
    NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(version)
        && AnyClass::get(c"CATapDescription").is_some()
        && symbol(c"AudioHardwareCreateProcessTap").is_some()
}
