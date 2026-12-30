//! Which apps use the microphone and play sound. Core Audio only tells that they do; no sound is
//! read and no permission is needed.

use super::capture::{get, get_objects, get_string, SYSTEM};
use crate::AudioProcess;
use objc2_core_audio::{
    kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioProcessPropertyBundleID,
    kAudioProcessPropertyIsRunning, kAudioProcessPropertyIsRunningInput,
    kAudioProcessPropertyIsRunningOutput, AudioObjectAddPropertyListener, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertySelector, AudioObjectRemovePropertyListener,
};
use std::ffi::c_void;
use std::ptr::NonNull;

type OnChange = Box<dyn Fn() + Send + Sync>;

/// Listeners for `IsRunningInput` and `IsRunningOutput` can be added but are never called (seen on
/// macOS 26.2); this one is.
const OF_PROCESS: AudioObjectPropertySelector = kAudioProcessPropertyIsRunning;

pub struct Watch {
    /// Never freed: Core Audio may still be calling it when a listener is removed.
    on_change: &'static OnChange,
    followed: Vec<AudioObjectID>,
}

unsafe extern "C-unwind" fn changed(
    _object: AudioObjectID,
    _count: u32,
    _addresses: NonNull<AudioObjectPropertyAddress>,
    client: *mut c_void,
) -> i32 {
    // SAFETY: `client` is the leaked closure of a `Watch`.
    let on_change = unsafe { &*client.cast::<OnChange>() };
    on_change();
    0
}

fn address(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

impl Watch {
    pub fn start(on_change: OnChange) -> Self {
        let watch = Self {
            on_change: Box::leak(Box::new(on_change)),
            followed: Vec::new(),
        };
        watch.listen(SYSTEM, kAudioHardwarePropertyProcessObjectList, true);
        watch
    }

    /// Returns whether Core Audio agreed. It does not for a process that has just ended.
    fn listen(
        &self,
        object: AudioObjectID,
        selector: AudioObjectPropertySelector,
        on: bool,
    ) -> bool {
        let client = std::ptr::from_ref(self.on_change).cast_mut().cast();
        let address = address(selector);
        // SAFETY: the client data lives for ever.
        let status = unsafe {
            if on {
                AudioObjectAddPropertyListener(
                    object,
                    NonNull::from(&address),
                    Some(changed),
                    client,
                )
            } else {
                AudioObjectRemovePropertyListener(
                    object,
                    NonNull::from(&address),
                    Some(changed),
                    client,
                )
            }
        };
        status == 0
    }

    pub fn read(&mut self) -> Vec<AudioProcess> {
        let objects = get_objects(
            SYSTEM,
            kAudioHardwarePropertyProcessObjectList,
            kAudioObjectPropertyScopeGlobal,
        );
        // Listeners of a process that ended went with its object.
        self.followed.retain(|object| objects.contains(object));
        for &object in &objects {
            if !self.followed.contains(&object)
                && self.listen(object, OF_PROCESS, true)
            {
                self.followed.push(object);
            }
        }
        // After the listeners are there, so that no change falls in between.
        let is_on = |object, selector| get::<u32>(object, selector).is_some_and(|on| on != 0);
        objects
            .into_iter()
            .map(|object| AudioProcess {
                bundle_id: get_string(object, kAudioProcessPropertyBundleID).unwrap_or_default(),
                input: is_on(object, kAudioProcessPropertyIsRunningInput),
                output: is_on(object, kAudioProcessPropertyIsRunningOutput),
            })
            .collect()
    }

    /// Processes whose changes are being told.
    #[cfg(test)]
    pub fn followed(&self) -> usize {
        self.followed.len()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.listen(SYSTEM, kAudioHardwarePropertyProcessObjectList, false);
        for &object in &self.followed {
            self.listen(object, OF_PROCESS, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only looks at the list of this Mac; run with `--nocapture` to see it.
    #[test]
    #[ignore = "needs a Mac with sound"]
    fn lists_the_processes_of_this_mac() {
        let mut watch = Watch::start(Box::new(|| {}));
        let found = watch.read();
        for process in &found {
            println!("{process:?}");
        }
        println!("{} processes, {} followed", found.len(), watch.followed());
        assert!(!found.is_empty() && watch.followed() > 0);
        // A second look adds no second listener.
        let before = watch.followed();
        watch.read();
        assert!(watch.followed().abs_diff(before) < 5);
    }
}
