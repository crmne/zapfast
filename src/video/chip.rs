//! H.264 decoding on the Mac's video chip, through VideoToolbox. It hands back pictures already at
//! the size they are shown, so a 4K video costs the processor no more than a small one.

use std::ffi::{c_int, c_void};
use std::ptr::{null, null_mut};

type Ref = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct Time {
    value: i64,
    scale: i32,
    flags: u32,
    epoch: i64,
}

const NO_TIME: Time = Time {
    value: 0,
    scale: 0,
    flags: 0,
    epoch: 0,
};

#[repr(C)]
struct Timing {
    duration: Time,
    shown: Time,
    decoded: Time,
}

type Callback = extern "C" fn(*mut c_void, *mut c_void, i32, u32, Ref, Time, Time);

#[repr(C)]
struct CallbackRecord {
    callback: Callback,
    context: *mut c_void,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFAllocatorNull: Ref;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRelease(value: Ref);
    fn CFNumberCreate(allocator: Ref, kind: isize, value: *const c_void) -> Ref;
    fn CFDictionaryCreate(
        allocator: Ref,
        keys: *const Ref,
        values: *const Ref,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> Ref;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: Ref,
        count: usize,
        sets: *const *const u8,
        sizes: *const usize,
        length_bytes: c_int,
        out: *mut Ref,
    ) -> i32;
    fn CMBlockBufferCreateWithMemoryBlock(
        allocator: Ref,
        memory: *mut c_void,
        length: usize,
        block_allocator: Ref,
        source: *const c_void,
        offset: usize,
        data_length: usize,
        flags: u32,
        out: *mut Ref,
    ) -> i32;
    fn CMSampleBufferCreateReady(
        allocator: Ref,
        data: Ref,
        format: Ref,
        samples: isize,
        timings: isize,
        timing: *const Timing,
        sizes: isize,
        size: *const usize,
        out: *mut Ref,
    ) -> i32;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: Ref;
    static kCVPixelBufferWidthKey: Ref;
    static kCVPixelBufferHeightKey: Ref;
    fn CVPixelBufferLockBaseAddress(buffer: Ref, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: Ref, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddress(buffer: Ref) -> *const u8;
    fn CVPixelBufferGetBytesPerRow(buffer: Ref) -> usize;
    fn CVPixelBufferGetWidth(buffer: Ref) -> usize;
    fn CVPixelBufferGetHeight(buffer: Ref) -> usize;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTDecompressionSessionCreate(
        allocator: Ref,
        format: Ref,
        specification: Ref,
        attributes: Ref,
        callback: *const CallbackRecord,
        out: *mut Ref,
    ) -> i32;
    fn VTDecompressionSessionDecodeFrame(
        session: Ref,
        sample: Ref,
        flags: u32,
        frame: *mut c_void,
        info: *mut u32,
    ) -> i32;
    fn VTDecompressionSessionInvalidate(session: Ref);
}

/// Releases a Core Foundation object when dropped.
struct Owned(Ref);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: The object came from a Create call and is released once.
            unsafe { CFRelease(self.0) }
        }
    }
}

/// 32-bit BGRA, which the chip converts to with the video's own colours.
const BGRA: i32 = i32::from_be_bytes(*b"BGRA");
const INT32: isize = 3;
const READ_ONLY: u64 = 1;
/// Only primes the decoder: a picture before the one sought.
const DO_NOT_OUTPUT: u32 = 1 << 1;

pub(super) struct Decoder {
    session: Owned,
    format: Owned,
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: The session is live until the release that follows.
        unsafe { VTDecompressionSessionInvalidate(self.session.0) }
    }
}

/// Where [`finished`] leaves the picture of one [`Decoder::decode`], or why there is none.
struct Slot {
    turns: u8,
    picture: Result<Option<egui::ColorImage>, i32>,
}

/// Copies the finished picture out, upright, while the chip's buffer is locked.
extern "C" fn finished(
    _: *mut c_void,
    frame: *mut c_void,
    status: i32,
    _: u32,
    buffer: Ref,
    _: Time,
    _: Time,
) {
    if frame.is_null() {
        return;
    }
    // SAFETY: `frame` is the slot `decode` passed for this call, which outlives it because the
    // decode is synchronous. The buffer is live for the callback and locked while it is read.
    unsafe {
        let Slot { turns, picture } = &mut *frame.cast::<Slot>();
        if status != 0 {
            *picture = Err(status);
            return;
        }
        if buffer.is_null() {
            return;
        }
        if CVPixelBufferLockBaseAddress(buffer, READ_ONLY) != 0 {
            return;
        }
        let base = CVPixelBufferGetBaseAddress(buffer);
        let stride = CVPixelBufferGetBytesPerRow(buffer);
        let size = (
            CVPixelBufferGetWidth(buffer),
            CVPixelBufferGetHeight(buffer),
        );
        if !base.is_null() && size.0 > 0 && size.1 > 0 && stride >= size.0 * 4 {
            let bytes = std::slice::from_raw_parts(base, stride * (size.1 - 1) + size.0 * 4);
            *picture = Ok(Some(upright(bytes, stride, size, *turns)));
        }
        CVPixelBufferUnlockBaseAddress(buffer, READ_ONLY);
    }
}

/// Turns BGRA rows into a picture turned clockwise by `turns` quarter turns.
fn upright(
    bytes: &[u8],
    stride: usize,
    (width, height): (usize, usize),
    turns: u8,
) -> egui::ColorImage {
    let color = |&[blue, green, red, _]: &[u8; 4]| egui::Color32::from_rgb(red, green, blue);
    let row = |y: usize| &bytes[y * stride..][..width * 4];
    let mut pixels = Vec::with_capacity(width * height);
    let size = match turns % 4 {
        0 => {
            for y in 0..height {
                pixels.extend(row(y).as_chunks::<4>().0.iter().map(color));
            }
            [width, height]
        }
        2 => {
            for y in (0..height).rev() {
                pixels.extend(row(y).as_chunks::<4>().0.iter().rev().map(color));
            }
            [width, height]
        }
        turns => {
            pixels.resize(width * height, egui::Color32::BLACK);
            for y in 0..height {
                for (x, pixel) in row(y).as_chunks::<4>().0.iter().enumerate() {
                    let (to_x, to_y) = if turns == 1 {
                        (height - 1 - y, x)
                    } else {
                        (y, width - 1 - x)
                    };
                    pixels[to_y * height + to_x] = color(pixel);
                }
            }
            [height, width]
        }
    };
    egui::ColorImage::new(size, pixels)
}

impl Decoder {
    /// A decoder whose pictures come out at `size`, or `None` when the chip does not take this
    /// video.
    pub(super) fn new(sps: &[u8], pps: &[u8], (width, height): (u32, u32)) -> Option<Self> {
        let sets = [sps.as_ptr(), pps.as_ptr()];
        let sizes = [sps.len(), pps.len()];
        let mut format = null();
        // SAFETY: Both parameter sets outlive the call, which copies them. Every object made here
        // is owned by an `Owned`, and the session keeps its own references.
        unsafe {
            let status = CMVideoFormatDescriptionCreateFromH264ParameterSets(
                null(),
                2,
                sets.as_ptr(),
                sizes.as_ptr(),
                4,
                &mut format,
            );
            let format = Owned(format);
            if status != 0 || format.0.is_null() {
                return None;
            }
            let numbers = [
                BGRA,
                i32::try_from(width).ok()?,
                i32::try_from(height).ok()?,
            ]
            .map(|number| Owned(CFNumberCreate(null(), INT32, (&raw const number).cast())));
            let keys = [
                kCVPixelBufferPixelFormatTypeKey,
                kCVPixelBufferWidthKey,
                kCVPixelBufferHeightKey,
            ];
            let values = [numbers[0].0, numbers[1].0, numbers[2].0];
            let attributes = Owned(CFDictionaryCreate(
                null(),
                keys.as_ptr(),
                values.as_ptr(),
                3,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            ));
            let record = CallbackRecord {
                callback: finished,
                context: null_mut(),
            };
            let mut session = null();
            let status = VTDecompressionSessionCreate(
                null(),
                format.0,
                null(),
                attributes.0,
                &record,
                &mut session,
            );
            (status == 0 && !session.is_null()).then(|| Self {
                session: Owned(session),
                format,
            })
        }
    }

    /// Decodes one MP4 sample. `Ok(None)` when no picture was wanted or came out.
    pub(super) fn decode(
        &self,
        sample: &[u8],
        wanted: bool,
        turns: u8,
    ) -> Result<Option<egui::ColorImage>, i32> {
        let mut slot = Slot {
            turns,
            picture: Ok(None),
        };
        // SAFETY: The block buffer borrows `sample` without freeing it, and the decode is
        // synchronous, so the sample and the slot outlive every use. The format is live.
        unsafe {
            let mut block = null();
            let status = CMBlockBufferCreateWithMemoryBlock(
                null(),
                sample.as_ptr().cast_mut().cast(),
                sample.len(),
                kCFAllocatorNull,
                null(),
                0,
                sample.len(),
                0,
                &mut block,
            );
            let block = Owned(block);
            if status != 0 {
                return Err(status);
            }
            let timing = Timing {
                duration: NO_TIME,
                shown: NO_TIME,
                decoded: NO_TIME,
            };
            let size = sample.len();
            let mut buffer = null();
            let status = CMSampleBufferCreateReady(
                null(),
                block.0,
                self.format.0,
                1,
                1,
                &timing,
                1,
                &size,
                &mut buffer,
            );
            let buffer = Owned(buffer);
            if status != 0 {
                return Err(status);
            }
            let status = VTDecompressionSessionDecodeFrame(
                self.session.0,
                buffer.0,
                if wanted { 0 } else { DO_NOT_OUTPUT },
                (&raw mut slot).cast(),
                null_mut(),
            );
            if status != 0 {
                return Err(status);
            }
        }
        slot.picture
    }
}
