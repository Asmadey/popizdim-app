use crate::{Error, Result, SAMPLE_RATE};
use objc2_audio_toolbox::{
    kAudioConverterEncodeBitRate, kAudioFileM4AType, kExtAudioFileProperty_AudioConverter,
    kExtAudioFileProperty_ClientDataFormat, kExtAudioFileProperty_ConverterConfig,
    AudioConverterRef, AudioConverterSetProperty, ExtAudioFileCreateWithURL, ExtAudioFileDispose,
    ExtAudioFileGetProperty, ExtAudioFileRef, ExtAudioFileSetProperty, ExtAudioFileWrite,
};
use objc2_core_audio_types::{
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsPacked, kAudioFormatLinearPCM, kAudioFormatMPEG4AAC,
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription,
};
use objc2_core_foundation::CFURL;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{null, NonNull};

const BITS_PER_SECOND: u32 = 32_000;
const CHUNK: usize = 16_384;

/// `samples(at, chunk)` fills the chunk with the audio from sample `at` on.
pub fn write(len: usize, out: &Path, samples: impl Fn(usize, &mut [f32])) -> Result<()> {
    if out.exists() {
        return Err(Error::new(format!("{} already exists", out.display())));
    }
    let result = encode(len, out, samples);
    if result.is_err() {
        let _ = std::fs::remove_file(out);
    }
    result
}

fn encode(len: usize, out: &Path, samples: impl Fn(usize, &mut [f32])) -> Result<()> {
    let url = CFURL::from_file_path(out).ok_or_else(|| Error::new("bad path"))?;
    let aac = AudioStreamBasicDescription {
        mSampleRate: SAMPLE_RATE as f64,
        mFormatID: kAudioFormatMPEG4AAC,
        mFormatFlags: 0,
        mBytesPerPacket: 0,
        mFramesPerPacket: 1024,
        mBytesPerFrame: 0,
        mChannelsPerFrame: 1,
        mBitsPerChannel: 0,
        mReserved: 0,
    };
    let pcm = AudioStreamBasicDescription {
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
        mBytesPerPacket: 4,
        mFramesPerPacket: 1,
        mBytesPerFrame: 4,
        mBitsPerChannel: 32,
        ..aac
    };
    let mut file: ExtAudioFileRef = std::ptr::null_mut();
    // SAFETY: all pointers are to live values of the sizes given, and `file` is disposed of once.
    unsafe {
        check(ExtAudioFileCreateWithURL(
            &url,
            kAudioFileM4AType,
            NonNull::from(&aac),
            null(),
            0,
            NonNull::from(&mut file),
        ))?;
        let written = configure(file, &pcm).and_then(|()| {
            let mut chunk = vec![0.0f32; CHUNK];
            for at in (0..len).step_by(CHUNK) {
                let chunk = &mut chunk[..CHUNK.min(len - at)];
                samples(at, chunk);
                let buffers = AudioBufferList {
                    mNumberBuffers: 1,
                    mBuffers: [AudioBuffer {
                        mNumberChannels: 1,
                        mDataByteSize: size_of_val(chunk) as u32,
                        mData: chunk.as_mut_ptr().cast(),
                    }],
                };
                check(ExtAudioFileWrite(
                    file,
                    chunk.len() as u32,
                    NonNull::from(&buffers),
                ))?;
            }
            Ok(())
        });
        // Writes the index of the file, so its result counts.
        let disposed = check(ExtAudioFileDispose(file));
        written.and(disposed)
    }
}

unsafe fn configure(file: ExtAudioFileRef, pcm: &AudioStreamBasicDescription) -> Result<()> {
    check(ExtAudioFileSetProperty(
        file,
        kExtAudioFileProperty_ClientDataFormat,
        size_of_val(pcm) as u32,
        NonNull::from(pcm).cast(),
    ))?;
    let mut converter: AudioConverterRef = std::ptr::null_mut();
    let mut size = size_of::<AudioConverterRef>() as u32;
    check(ExtAudioFileGetProperty(
        file,
        kExtAudioFileProperty_AudioConverter,
        NonNull::from(&mut size),
        NonNull::from(&mut converter).cast(),
    ))?;
    check(AudioConverterSetProperty(
        converter,
        kAudioConverterEncodeBitRate,
        size_of::<u32>() as u32,
        NonNull::from(&BITS_PER_SECOND).cast(),
    ))?;
    // Makes the file take over the changed converter settings.
    let config: *const c_void = null();
    check(ExtAudioFileSetProperty(
        file,
        kExtAudioFileProperty_ConverterConfig,
        size_of_val(&config) as u32,
        NonNull::from(&config).cast(),
    ))
}

fn check(status: i32) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(Error::new(format!(
            "cannot write the audio file ({status})"
        )))
    }
}
