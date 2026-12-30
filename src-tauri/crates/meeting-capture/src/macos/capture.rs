//! One running Core Audio input: a microphone, or a tap on everything the Mac plays.

use crate::{Error, MicChoice, Result, Source};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, AnyThread};
use objc2_core_audio::{
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceNameKey,
    kAudioAggregateDeviceTapAutoStartKey, kAudioAggregateDeviceTapListKey,
    kAudioAggregateDeviceUIDKey, kAudioDevicePropertyDeviceIsAlive, kAudioDevicePropertyStreams,
    kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyDevices, kAudioHardwarePropertyTranslatePIDToProcessObject,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyName, kAudioObjectPropertyScopeGlobal,
    kAudioObjectPropertyScopeInput, kAudioObjectSystemObject, kAudioStreamPropertyVirtualFormat,
    kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey, AudioDeviceCreateIOProcID,
    AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart, AudioDeviceStop,
    AudioHardwareCreateAggregateDevice, AudioHardwareDestroyAggregateDevice,
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectPropertyScope, AudioObjectPropertySelector,
};
use objc2_core_audio_types::{
    kAudioFormatFlagIsFloat, kAudioFormatLinearPCM, AudioBufferList, AudioStreamBasicDescription,
    AudioTimeStamp, AudioTimeStampFlags,
};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSUUID};
use std::ffi::{c_void, CStr};
use std::ptr::{null, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

/// How much audio waits in memory while the disk or the system is slow.
const RING_SECS: usize = 10;
/// Enough for `RING_SECS` even with tiny device buffers.
const RING_PACKETS: usize = 8192;

/// What one IOProc call delivered.
#[derive(Clone, Copy)]
pub struct Packet {
    /// Capture time of the first sample, on the clock of `now_ticks`.
    pub ticks: u64,
    pub frames: usize,
    /// Samples before this packet were lost.
    pub discontinuity: bool,
}

extern "C" {
    // Both only read a page the kernel maps into every process.
    fn mach_absolute_time() -> u64;
    fn mach_continuous_time() -> u64;
}

/// The recording clock. Unlike host time it goes on while the Mac sleeps.
pub fn now_ticks() -> u64 {
    // SAFETY: no preconditions; available since macOS 10.12.
    unsafe { mach_continuous_time() }
}

pub fn ticks_to_secs(ticks: u64) -> f64 {
    static SECS_PER_TICK: OnceLock<f64> = OnceLock::new();
    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> i32;
    }
    ticks as f64
        * SECS_PER_TICK.get_or_init(|| {
            let mut base = Timebase { numer: 1, denom: 1 };
            // SAFETY: writes the two fields.
            unsafe { mach_timebase_info(&mut base) };
            base.numer as f64 / base.denom as f64 * 1e-9
        })
}

/// Used by the IOProc only, except for `busy`.
struct Shared {
    samples: rtrb::Producer<f32>,
    packets: rtrb::Producer<Packet>,
    next_sample_time: f64,
    lost: bool,
    busy: AtomicBool,
}

pub struct Capture {
    device: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    shared: *mut Shared,
    samples: rtrb::Consumer<f32>,
    packets: rtrb::Consumer<Packet>,
    rate: f64,
    /// The default device this capture belongs to, and which default that is.
    follows: Option<(AudioObjectPropertySelector, AudioObjectID)>,
    // Destroyed after the IOProc, in `Drop`.
    _tap: Option<Tap>,
}

// SAFETY: `shared` is owned by this struct; the HAL functions may be called from any thread.
unsafe impl Send for Capture {}

impl Capture {
    pub fn open(source: Source, mic: &MicChoice) -> Result<Self> {
        let (device, tap, follows) = match source {
            Source::Mic => match mic {
                MicChoice::FollowSystem => {
                    let selector = kAudioHardwarePropertyDefaultInputDevice;
                    let device = default_device(selector)
                        .ok_or_else(|| Error::new("no microphone is connected"))?;
                    (device, None, Some((selector, device)))
                }
                MicChoice::Named(name) => {
                    let device = input_named(name)
                        .ok_or_else(|| Error::new(format!("\"{name}\" is not connected")))?;
                    (device, None, None)
                }
            },
            Source::System => {
                let selector = kAudioHardwarePropertyDefaultOutputDevice;
                let output = default_device(selector)
                    .ok_or_else(|| Error::new("no sound output is connected"))?;
                let tap = Tap::new()?;
                (tap.aggregate, Some(tap), Some((selector, output)))
            }
        };
        let rate = input_rate(device)?;

        let (samples_in, samples) = rtrb::RingBuffer::new(rate as usize * RING_SECS);
        let (packets_in, packets) = rtrb::RingBuffer::new(RING_PACKETS);
        let shared = Box::into_raw(Box::new(Shared {
            samples: samples_in,
            packets: packets_in,
            next_sample_time: -1.0,
            lost: false,
            busy: AtomicBool::new(false),
        }));
        let mut capture = Self {
            device,
            proc_id: None,
            shared,
            samples,
            packets,
            rate,
            follows,
            _tap: tap,
        };
        // SAFETY: `shared` outlives the IOProc, see `Drop`.
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                device,
                Some(io_proc),
                shared.cast(),
                NonNull::from(&mut capture.proc_id),
            )
        };
        check(status, "cannot open the device")?;
        // SAFETY: device and IOProc are valid.
        let status = unsafe { AudioDeviceStart(device, capture.proc_id) };
        check(status, "cannot start the device")?;
        Ok(capture)
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Moves the next packet's samples into `samples`.
    pub fn read(&mut self, samples: &mut Vec<f32>) -> Option<Packet> {
        let packet = self.packets.pop().ok()?;
        samples.clear();
        // The samples were committed before the packet.
        if let Ok(chunk) = self.samples.read_chunk(packet.frames) {
            let (a, b) = chunk.as_slices();
            samples.extend_from_slice(a);
            samples.extend_from_slice(b);
            chunk.commit_all();
        }
        Some(packet)
    }

    /// Why this capture has to be opened again, if it has to.
    pub fn changed(&self) -> Option<&'static str> {
        if let Some((selector, device)) = self.follows {
            if default_device(selector) != Some(device) {
                return Some("the default sound device changed");
            }
        }
        let alive: Option<u32> = get(self.device, kAudioDevicePropertyDeviceIsAlive);
        if alive != Some(1) {
            return Some("the sound device was disconnected");
        }
        match input_rate(self.device) {
            Ok(rate) if rate == self.rate => None,
            _ => Some("the sound device changed its format"),
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if self.proc_id.is_some() {
            // SAFETY: device and IOProc belong to this capture. Errors mean the device is gone.
            unsafe {
                AudioDeviceStop(self.device, self.proc_id);
                AudioDeviceDestroyIOProcID(self.device, self.proc_id);
            }
        }
        // The calls above wait for a running IOProc; should one still be inside, leak its data.
        for _ in 0..100 {
            // SAFETY: `shared` is valid until freed here.
            if !unsafe { &*std::ptr::addr_of!((*self.shared).busy) }.load(Ordering::Acquire) {
                // SAFETY: the IOProc is gone and nobody else has the pointer.
                drop(unsafe { Box::from_raw(self.shared) });
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Runs on the real-time audio thread: no allocation, locks, or system calls.
unsafe extern "C-unwind" fn io_proc(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    input_time: NonNull<AudioTimeStamp>,
    _output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    // SAFETY: `client` is the `Shared` of a live capture; only this thread uses these fields.
    // Core Audio's buffers are valid for the duration of the call.
    unsafe {
        let shared = client.cast::<Shared>();
        let busy = &*std::ptr::addr_of!((*shared).busy);
        busy.store(true, Ordering::Release);
        deliver(
            &mut *std::ptr::addr_of_mut!((*shared).samples),
            &mut *std::ptr::addr_of_mut!((*shared).packets),
            &mut *std::ptr::addr_of_mut!((*shared).next_sample_time),
            &mut *std::ptr::addr_of_mut!((*shared).lost),
            input.as_ref(),
            input_time.as_ref(),
        );
        busy.store(false, Ordering::Release);
    }
    0
}

unsafe fn deliver(
    samples: &mut rtrb::Producer<f32>,
    packets: &mut rtrb::Producer<Packet>,
    next_sample_time: &mut f64,
    lost: &mut bool,
    input: &AudioBufferList,
    time: &AudioTimeStamp,
) {
    let buffers =
        std::slice::from_raw_parts(input.mBuffers.as_ptr(), input.mNumberBuffers as usize);
    let frames_of = |b: &objc2_core_audio_types::AudioBuffer| {
        b.mDataByteSize as usize / (4 * b.mNumberChannels.max(1) as usize)
    };
    let usable = || {
        buffers
            .iter()
            .filter(|b| !b.mData.is_null() && b.mNumberChannels > 0)
    };
    let Some(frames) = usable().map(frames_of).min().filter(|&f| f > 0) else {
        return;
    };
    let channels: u32 = usable().map(|b| b.mNumberChannels).sum();

    // The clock of the recording goes on during sleep, host time does not.
    let host_now = mach_absolute_time();
    let ticks = if time.mFlags.contains(AudioTimeStampFlags::HostTimeValid) {
        now_ticks()
            .wrapping_add(time.mHostTime)
            .wrapping_sub(host_now)
    } else {
        now_ticks()
    };
    if time.mFlags.contains(AudioTimeStampFlags::SampleTimeValid) {
        if *next_sample_time >= 0.0 && (time.mSampleTime - *next_sample_time).abs() >= 1.0 {
            *lost = true;
        }
        *next_sample_time = time.mSampleTime + frames as f64;
    }

    if packets.is_full() {
        *lost = true;
        return;
    }
    let Ok(chunk) = samples.write_chunk_uninit(frames) else {
        *lost = true;
        return;
    };
    let gain = 1.0 / channels as f32;
    chunk.fill_from_iter((0..frames).map(|frame| {
        let mut sum = 0.0;
        for buffer in usable() {
            let n = buffer.mNumberChannels as usize;
            let data = buffer.mData.cast::<f32>().add(frame * n);
            for channel in 0..n {
                sum += *data.add(channel);
            }
        }
        sum * gain
    }));
    let _ = packets.push(Packet {
        ticks,
        frames,
        discontinuity: std::mem::take(lost),
    });
}

/// A tap on the output of all processes but this one, inside a private aggregate device.
struct Tap {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
}

impl Tap {
    fn new() -> Result<Self> {
        type Create = unsafe extern "C" fn(*const AnyObject, *mut AudioObjectID) -> i32;
        let unsupported = || Error::new("system audio needs macOS 14.2 or newer");
        let class = AnyClass::get(c"CATapDescription").ok_or_else(unsupported)?;
        let create = super::symbol(c"AudioHardwareCreateProcessTap").ok_or_else(unsupported)?;
        // SAFETY: the signature from AudioHardwareTapping.h.
        let create: Create = unsafe { std::mem::transmute(create) };

        let own: Vec<Retained<NSNumber>> =
            own_process().map(NSNumber::new_u32).into_iter().collect();
        let excluded = NSArray::from_retained_slice(&own);
        // SAFETY: selectors and types from CATapDescription.h.
        let (description, uid): (Retained<AnyObject>, Retained<NSString>) = unsafe {
            let description: Allocated<AnyObject> = msg_send![class, alloc];
            let description: Retained<AnyObject> = msg_send![
                description,
                initStereoGlobalTapButExcludeProcesses: &*excluded
            ];
            let _: () = msg_send![&description, setPrivate: true];
            let _: () = msg_send![&description, setName: &*NSString::from_str("Meeting")];
            let uuid: Retained<NSUUID> = msg_send![&description, UUID];
            (description, uuid.UUIDString())
        };
        let mut this = Self {
            tap: 0,
            aggregate: 0,
        };
        // SAFETY: both pointers are valid.
        let status = unsafe { create(&*description, &mut this.tap) };
        check(status, "cannot tap the system audio")?;

        let key = |key: &CStr| NSString::from_str(&key.to_string_lossy());
        let yes = || Retained::into_super(Retained::into_super(NSNumber::new_bool(true)));
        let sub_tap: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_retained_objects(
                &[
                    &*key(kAudioSubTapUIDKey),
                    &*key(kAudioSubTapDriftCompensationKey),
                ],
                &[any(&uid), any(&yes())],
            );
        // Without a real device inside, the aggregate runs on the clock of the tap itself, has no
        // microphone of a headset among its inputs, and does not keep the output device busy.
        let description: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_retained_objects(
                &[
                    &*key(kAudioAggregateDeviceNameKey),
                    &*key(kAudioAggregateDeviceUIDKey),
                    &*key(kAudioAggregateDeviceIsPrivateKey),
                    &*key(kAudioAggregateDeviceTapAutoStartKey),
                    &*key(kAudioAggregateDeviceTapListKey),
                ],
                &[
                    any(&NSString::from_str("Meeting")),
                    any(&NSUUID::init(NSUUID::alloc()).UUIDString()),
                    any(&yes()),
                    any(&NSNumber::new_bool(false)),
                    any(&NSArray::from_retained_slice(&[sub_tap])),
                ],
            );
        // SAFETY: NSDictionary is toll-free bridged to CFDictionary.
        let status = unsafe {
            AudioHardwareCreateAggregateDevice(
                &*Retained::as_ptr(&description).cast::<CFDictionary>(),
                NonNull::from(&mut this.aggregate),
            )
        };
        check(status, "cannot create the recording device")?;
        Ok(this)
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        type Destroy = unsafe extern "C" fn(AudioObjectID) -> i32;
        // SAFETY: both objects belong to this struct; signature from AudioHardwareTapping.h.
        unsafe {
            if self.aggregate != 0 {
                AudioHardwareDestroyAggregateDevice(self.aggregate);
            }
            if let Some(destroy) = super::symbol(c"AudioHardwareDestroyProcessTap") {
                if self.tap != 0 {
                    std::mem::transmute::<*mut c_void, Destroy>(destroy)(self.tap);
                }
            }
        }
    }
}

fn any<T: objc2::Message>(object: &Retained<T>) -> Retained<AnyObject> {
    // SAFETY: every Objective-C object is an AnyObject.
    unsafe { Retained::cast_unchecked(object.clone()) }
}

fn check(status: i32, what: &str) -> Result<()> {
    if status == 0 {
        return Ok(());
    }
    let bytes = status.to_be_bytes();
    let code = if bytes.iter().all(|b| b.is_ascii_graphic()) {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        status.to_string()
    };
    Err(Error::new(format!("{what} ({code})")))
}

fn address(
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Plain values that any bit pattern is valid for.
pub trait Plain: Copy + Default {}
impl Plain for u32 {}
impl Plain for usize {}

pub fn get<T: Plain>(object: AudioObjectID, selector: AudioObjectPropertySelector) -> Option<T> {
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    // SAFETY: `size` bounds the write into `value`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address(selector, kAudioObjectPropertyScopeGlobal)),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == 0 && size as usize == size_of::<T>()).then_some(value)
}

pub fn get_objects(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Vec<AudioObjectID> {
    let address = address(selector, scope);
    let mut size = 0u32;
    // SAFETY: `size` bounds the write into the vector.
    unsafe {
        let status = AudioObjectGetPropertyDataSize(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
        );
        if status != 0 || size == 0 {
            return Vec::new();
        }
        let mut list = vec![0; size as usize / size_of::<AudioObjectID>()];
        let status = AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(list.as_mut_ptr()).cast(),
        );
        if status != 0 {
            return Vec::new();
        }
        list.truncate(size as usize / size_of::<AudioObjectID>());
        list
    }
}

/// `selector` has to be a property that holds a CFString.
pub fn get_string(object: AudioObjectID, selector: AudioObjectPropertySelector) -> Option<String> {
    let raw = get::<usize>(object, selector)?;
    // SAFETY: a CFString (toll-free NSString) that the caller releases.
    let text = unsafe { Retained::from_raw(raw as *mut NSString) };
    text.map(|text| text.to_string())
}

pub const SYSTEM: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;

fn default_device(selector: AudioObjectPropertySelector) -> Option<AudioObjectID> {
    get(SYSTEM, selector).filter(|&id| id != 0)
}

fn input_named(name: &str) -> Option<AudioObjectID> {
    let scope = kAudioObjectPropertyScopeGlobal;
    get_objects(SYSTEM, kAudioHardwarePropertyDevices, scope)
        .into_iter()
        .find(|&id| {
            get_string(id, kAudioObjectPropertyName).is_some_and(|device| device == name)
                && input_rate(id).is_ok()
        })
}

/// Sample rate of the device's first input stream, which must be in the usual float format.
fn input_rate(device: AudioObjectID) -> Result<f64> {
    let scope = kAudioObjectPropertyScopeInput;
    let streams = get_objects(device, kAudioDevicePropertyStreams, scope);
    let stream = *streams
        .first()
        .ok_or_else(|| Error::new("the device has no sound input"))?;
    // SAFETY: plain numbers; `size` bounds the write.
    let format = unsafe {
        let mut format: AudioStreamBasicDescription = std::mem::zeroed();
        let mut size = size_of::<AudioStreamBasicDescription>() as u32;
        let status = AudioObjectGetPropertyData(
            stream,
            NonNull::from(&address(
                kAudioStreamPropertyVirtualFormat,
                kAudioObjectPropertyScopeGlobal,
            )),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut format).cast(),
        );
        check(status, "cannot read the format of the device")?;
        format
    };
    if format.mFormatID != kAudioFormatLinearPCM
        || format.mFormatFlags & kAudioFormatFlagIsFloat == 0
        || format.mBitsPerChannel != 32
        || !(4_000.0..=1_000_000.0).contains(&format.mSampleRate)
    {
        return Err(Error::new("the device has an unknown sound format"));
    }
    Ok(format.mSampleRate)
}

/// Core Audio's object for this process, which exists once the process has used audio.
fn own_process() -> Option<AudioObjectID> {
    let pid = std::process::id();
    let mut object: AudioObjectID = 0;
    let mut size = size_of::<AudioObjectID>() as u32;
    // SAFETY: the qualifier is a pid_t; `size` bounds the write.
    let status = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM,
            NonNull::from(&address(
                kAudioHardwarePropertyTranslatePIDToProcessObject,
                kAudioObjectPropertyScopeGlobal,
            )),
            size_of::<u32>() as u32,
            std::ptr::from_ref(&pid).cast(),
            NonNull::from(&mut size),
            NonNull::from(&mut object).cast(),
        )
    };
    (status == 0 && object != 0).then_some(object)
}
