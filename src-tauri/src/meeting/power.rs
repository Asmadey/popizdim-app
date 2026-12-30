//! Keeps the Mac from falling asleep by itself during a recording.

/// Prevents idle sleep while it exists. macOS also drops the request when the
/// process ends, however it ends.
pub struct Awake {
    #[cfg(target_os = "macos")]
    id: u32,
}

#[cfg(target_os = "macos")]
mod iokit {
    use core_foundation::string::CFStringRef;

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        pub fn IOPMAssertionCreateWithName(
            kind: CFStringRef,
            level: u32,
            name: CFStringRef,
            id: *mut u32,
        ) -> i32;
        pub fn IOPMAssertionRelease(id: u32) -> i32;
    }
    /// `kIOPMAssertionLevelOn`
    pub const ON: u32 = 255;
}

impl Awake {
    #[cfg(target_os = "macos")]
    pub fn new(reason: &str) -> Option<Self> {
        use core_foundation::{base::TCFType, string::CFString};
        let kind = CFString::new("PreventUserIdleSystemSleep");
        let reason = CFString::new(reason);
        let mut id = 0;
        // SAFETY: both strings outlive the call and `id` is a valid out pointer.
        let status = unsafe {
            iokit::IOPMAssertionCreateWithName(
                kind.as_concrete_TypeRef(),
                iokit::ON,
                reason.as_concrete_TypeRef(),
                &mut id,
            )
        };
        if status != 0 {
            log::warn!("macOS refused to stay awake (code {status:#x})");
            return None;
        }
        Some(Self { id })
    }

    #[cfg(not(target_os = "macos"))]
    pub fn new(_reason: &str) -> Option<Self> {
        None
    }
}

#[cfg(target_os = "macos")]
impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: `id` came from a successful create and is released once.
        unsafe { iokit::IOPMAssertionRelease(self.id) };
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn held(reason: &str) -> bool {
        let out = std::process::Command::new("pmset")
            .args(["-g", "assertions"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains(reason)
    }

    #[test]
    fn sleep_is_prevented_until_dropped() {
        let reason = format!("popizdim test {}", std::process::id());
        let awake = Awake::new(&reason).expect("assertion created");
        assert!(held(&reason));
        drop(awake);
        assert!(!held(&reason));
    }
}
