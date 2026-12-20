//! Camera capture for video calls, on every platform: Video4Linux through
//! linuxvideo on Linux, AVFoundation on macOS and Media Foundation on Windows
//! through nokhwa.
//!
//! A camera hands over frames in its own format (YU12/I420, YUYV, NV12, MJPEG, RGB or
//! grey) and at its own size. [`Source`] asks for the mode that best fits the
//! call and turns each frame into tightly packed YUV 4:2:0 at a size within
//! the call's budget, which is what the H.264 encoder and the corner preview
//! both read. A camera is opened, read and dropped on one thread: the
//! platforms' capture objects are not all `Send`.

/// A pixel layout this module converts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pixel {
    I420,
    Nv12,
    Yuyv,
    Mjpeg,
    Rgb,
    Bgr,
    Gray,
}

/// One way a camera can deliver: a size, a rate and a layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub pixel: Pixel,
}

/// What one read did.
pub enum Read {
    /// A whole frame landed in the buffer, taken from the camera at this instant: when the driver
    /// handed it over, before any conversion, so the time a frame carries does not depend on how
    /// long its conversion took.
    Frame(std::time::Instant),
    /// The camera delivered something that is not a picture; read again.
    Idle,
    /// The camera is gone: unplugged, taken by another program, or refused.
    Ended,
}

/// The cameras this machine has, as `(id, name)`, the id being what
/// [`Source::open`] takes back.
pub fn cameras() -> Vec<(String, String)> {
    let mut cameras = backend::list();
    for (_, name) in &mut cameras {
        if name.trim().is_empty() {
            *name = "Camera".to_owned();
        } else {
            *name = name.trim().to_owned();
        }
    }
    // A camera listed twice under one name is one camera with a second node.
    let mut seen = std::collections::HashSet::new();
    cameras.retain(|(_, name)| seen.insert(name.clone()));
    cameras
}

/// One open camera, delivering YUV 4:2:0 frames of [`Source::size`].
pub struct Source {
    camera: backend::Camera,
    /// The size frames are delivered at, both sides even.
    size: (usize, usize),
}

impl Source {
    /// Opens the camera `id` (the first one when `None`) in the mode that
    /// best fits `budget` at `fps`.
    pub fn open(id: Option<&str>, budget: (usize, usize), fps: u32) -> Result<Self, String> {
        let id = match id {
            Some(id) => id.to_owned(),
            None => {
                cameras()
                    .into_iter()
                    .next()
                    .ok_or_else(|| "no camera is connected".to_owned())?
                    .0
            }
        };
        let camera = backend::Camera::open(&id, budget, fps)?;
        let mode = camera.mode();
        let size = fit_even((mode.width as usize, mode.height as usize), budget);
        log::info!(
            "[CALL] camera opened {}x{} {:?} at {} fps, delivering {}x{}",
            mode.width,
            mode.height,
            mode.pixel,
            mode.fps,
            size.0,
            size.1
        );
        Ok(Self { camera, size })
    }

    /// The largest size frames are delivered at, both sides even: the camera's own shape within
    /// the budget it was opened with.
    pub fn size(&self) -> (usize, usize) {
        self.size
    }

    /// The rate a call plans for, from what the driver granted: a camera that reports under 5
    /// frames a second, or would not say, is taken to deliver 30 (see `granted_fps`).
    pub fn fps(&self) -> u32 {
        granted_fps(self.camera.mode().fps)
    }

    /// Waits for the next frame and writes it into `out` as YUV 4:2:0 of `size`: the Y plane,
    /// then U, then V. `size` is [`Source::size`] or a smaller size of the same shape, which is how
    /// a call sends a smaller picture when its path carries less.
    pub fn read(&mut self, out: &mut [u8], size: (usize, usize)) -> Read {
        let mut taken = None;
        let converted = self.camera.read(|pixel, data, width, height, stride| {
            taken = Some(std::time::Instant::now());
            match pixel {
                Pixel::I420 => planar_into(data, width, height, stride, size, out),
                Pixel::Nv12 => nv12_into(data, width, height, stride, size, out),
                _ => {
                    let Some(picture) = to_i420(pixel, data, width, height) else {
                        return false;
                    };
                    picture.scale_into(size, out);
                    true
                }
            }
        });
        match converted {
            Ok(true) => Read::Frame(taken.unwrap_or_else(std::time::Instant::now)),
            Ok(false) => Read::Idle,
            Err(error) => {
                log::warn!("[CALL] the camera stopped delivering: {error}");
                Read::Ended
            }
        }
    }

    /// Waits for the next frame and lets it go without converting it: the frames a call does not
    /// send cost a dequeue, not a conversion and a scale of the camera's full picture.
    pub fn skip(&mut self) -> Read {
        let mut taken = None;
        match self
            .camera
            .read(|_, _, _, _, _| taken = Some(std::time::Instant::now()))
        {
            Ok(()) => Read::Frame(taken.unwrap_or_else(std::time::Instant::now)),
            Err(error) => {
                log::warn!("[CALL] the camera stopped delivering: {error}");
                Read::Ended
            }
        }
    }

    /// Stops the stream; the device is released when the source is dropped.
    pub fn stop(&mut self) {
        self.camera.stop();
    }
}

/// The rate a call plans for from what the driver reports. Windows cameras through Media
/// Foundation can report 1 fps while delivering 15 or 30; planning for 1 fps sizes every frame
/// for a whole second and makes every fifth one a keyframe, which floods the link until the
/// measured cadence corrects it. Too high a guess only makes frames smaller until then, so a
/// rate below 5 is taken as unknown.
fn granted_fps(reported: u32) -> u32 {
    if reported < 5 { 30 } else { reported }
}

/// The mode a call asks for: the largest size that fits the budget either
/// way round at a usable rate, raw YUV before MJPEG at the same size since it
/// costs no decoding. A camera with only bigger pictures gives its smallest.
pub fn choose_mode(modes: &[Mode], budget: (usize, usize), fps: u32) -> Option<Mode> {
    let (long, short) = (budget.0.max(budget.1), budget.0.min(budget.1));
    let fits = |mode: &Mode| {
        let (width, height) = (mode.width as usize, mode.height as usize);
        width.max(height) <= long && width.min(height) <= short
    };
    let preference = |pixel: Pixel| match pixel {
        Pixel::I420 | Pixel::Nv12 => 3,
        Pixel::Yuyv => 2,
        Pixel::Mjpeg => 1,
        _ => 0,
    };
    let usable: Vec<&Mode> = modes
        .iter()
        .filter(|mode| mode.fps >= fps.min(15) && mode.width >= 2 && mode.height >= 2)
        .collect();
    let fitting: Vec<&Mode> = usable.iter().copied().filter(|mode| fits(mode)).collect();
    let pool = if fitting.is_empty() { usable } else { fitting };
    pool.into_iter()
        .max_by_key(|mode| {
            let pixels = u64::from(mode.width) * u64::from(mode.height);
            let size = if fits(mode) {
                pixels
            } else {
                u64::MAX - pixels
            };
            (size, mode.fps.min(fps), preference(mode.pixel))
        })
        .copied()
}

/// Scales `size` to the largest even size with the same shape that fits
/// `bounds` either way round, never upscaling.
pub fn fit_even(size: (usize, usize), bounds: (usize, usize)) -> (usize, usize) {
    let even = |value: f64| (((value.round() as usize) / 2) * 2).max(2);
    if size.0 == 0 || size.1 == 0 {
        return (even(bounds.0 as f64), even(bounds.1 as f64));
    }
    let (long, short) = (bounds.0.max(bounds.1), bounds.0.min(bounds.1));
    let (fit_w, fit_h) = if size.0 >= size.1 {
        (long, short)
    } else {
        (short, long)
    };
    let scale = (fit_w as f64 / size.0 as f64)
        .min(fit_h as f64 / size.1 as f64)
        .min(1.0);
    (even(size.0 as f64 * scale), even(size.1 as f64 * scale))
}

/// A YUV 4:2:0 picture with both sides even.
#[derive(Debug, PartialEq)]
pub struct I420 {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

impl I420 {
    /// Writes the picture at `size` into `out` (Y, U, V), nearest sample.
    pub fn scale_into(&self, size: (usize, usize), out: &mut [u8]) {
        let (width, height) = size;
        let (chroma_w, chroma_h) = (width / 2, height / 2);
        let (y_out, rest) = out.split_at_mut(width * height);
        let (u_out, v_out) = rest.split_at_mut(chroma_w * chroma_h);
        sample(&self.y, (self.width, self.height), y_out, (width, height));
        let source_chroma = (self.width / 2, self.height / 2);
        sample(&self.u, source_chroma, u_out, (chroma_w, chroma_h));
        sample(&self.v, source_chroma, v_out, (chroma_w, chroma_h));
    }
}

/// Copies one plane at another size, taking the nearest sample.
///
/// The source column of every output column is worked out once per plane rather than once per
/// pixel: a 1080p camera scaled for a call is a division per pixel otherwise, on the thread that
/// has to keep up with the camera.
fn sample(from: &[u8], from_size: (usize, usize), to: &mut [u8], to_size: (usize, usize)) {
    if from_size == to_size {
        let length = to.len().min(from.len());
        to[..length].copy_from_slice(&from[..length]);
        return;
    }
    if to_size.0 == 0 || to_size.1 == 0 {
        return;
    }
    let columns: Vec<usize> = (0..to_size.0)
        .map(|column| column * from_size.0 / to_size.0)
        .collect();
    for (row, line) in to.chunks_exact_mut(to_size.0).take(to_size.1).enumerate() {
        let start = row * from_size.1 / to_size.1 * from_size.0;
        match from.get(start..start + from_size.0) {
            Some(source) => {
                for (out, &column) in line.iter_mut().zip(&columns) {
                    *out = source.get(column).copied().unwrap_or(128);
                }
            }
            None => line.fill(128),
        }
    }
}

/// Converts one camera frame to YUV 4:2:0, dropping an odd last row or
/// column. YU12 requires even dimensions. `None` when the data does not hold a whole frame.
pub fn to_i420(pixel: Pixel, data: &[u8], width: usize, height: usize) -> Option<I420> {
    match pixel {
        Pixel::I420 => planar_to_i420(data, width, height, width),
        Pixel::Yuyv => yuyv_to_i420(data, width, height),
        Pixel::Nv12 => nv12_to_i420(data, width, height, width),
        Pixel::Mjpeg => {
            let picture =
                image::load_from_memory_with_format(data, image::ImageFormat::Jpeg).ok()?;
            let picture = picture.to_rgb8();
            let (width, height) = (picture.width() as usize, picture.height() as usize);
            rgb_to_i420(picture.as_raw(), width, height, false)
        }
        Pixel::Rgb => rgb_to_i420(data, width, height, false),
        Pixel::Bgr => rgb_to_i420(data, width, height, true),
        Pixel::Gray => {
            let (even_w, even_h) = (width & !1, height & !1);
            if even_w == 0 || even_h == 0 || data.len() < width * height {
                return None;
            }
            let mut y = Vec::with_capacity(even_w * even_h);
            for row in 0..even_h {
                y.extend_from_slice(&data[row * width..row * width + even_w]);
            }
            let chroma = vec![128; even_w * even_h / 4];
            Some(I420 {
                width: even_w,
                height: even_h,
                y,
                u: chroma.clone(),
                v: chroma,
            })
        }
    }
}

/// Validates `out_size` (even, `>= 2`) and splits `out` into packed Y, U, and V planes.
fn split_out_i420(
    out: &mut [u8],
    out_size: (usize, usize),
) -> Option<(&mut [u8], &mut [u8], &mut [u8])> {
    let (out_w, out_h) = out_size;
    if out_w < 2 || out_h < 2 || !out_w.is_multiple_of(2) || !out_h.is_multiple_of(2) {
        return None;
    }
    let y_len = out_w.checked_mul(out_h)?;
    let c_len = (out_w / 2).checked_mul(out_h / 2)?;
    let total = y_len.checked_add(c_len.checked_mul(2)?)?;
    let out = out.get_mut(..total)?;
    let (y_out, rest) = out.split_at_mut(y_len);
    let (u_out, v_out) = rest.split_at_mut(c_len);
    Some((y_out, u_out, v_out))
}

/// Copies a strided plane into a tightly packed destination of the same dimensions.
fn copy_plane(src: &[u8], src_stride: usize, dst: &mut [u8], width: usize, height: usize) {
    if src_stride == width {
        let len = width * height;
        dst[..len].copy_from_slice(&src[..len]);
        return;
    }
    for (row, dst_line) in dst.chunks_exact_mut(width).take(height).enumerate() {
        let start = row * src_stride;
        dst_line.copy_from_slice(&src[start..start + width]);
    }
}

/// One axis tap for pixel-center bilinear resampling with 8-bit fixed-point weights (`0..=256`).
#[derive(Clone, Copy)]
struct BilinearTap {
    x0: u32,
    x1: u32,
    wx: u16,
}

#[inline]
fn bilinear_tap(dst_idx: usize, src_n: usize, dst_n: usize) -> BilinearTap {
    debug_assert!(src_n >= 1 && dst_n >= 1);
    let src = src_n as u64;
    let dst = dst_n as u64;
    let num = (2 * dst_idx as u64 + 1) * src;
    if num <= dst {
        return BilinearTap {
            x0: 0,
            x1: 0,
            wx: 0,
        };
    }
    let pos = num - dst;
    let denom = 2 * dst;
    let max_pos = (src - 1) * denom;
    if pos >= max_pos {
        let last = (src_n - 1) as u32;
        return BilinearTap {
            x0: last,
            x1: last,
            wx: 0,
        };
    }
    let i0 = (pos / denom) as u32;
    let rem = pos % denom;
    let wx = ((rem * 256 + dst) / denom) as u16;
    BilinearTap {
        x0: i0,
        x1: i0 + 1,
        wx,
    }
}

/// Precomputes horizontal bilinear taps on the stack for typical frame widths (up to 2048 px),
/// falling back to a `Vec` only for wider outputs.
fn with_bilinear_taps(src_n: usize, dst_n: usize, f: impl FnOnce(&[BilinearTap])) {
    const STACK_TAPS: usize = 2048;
    if dst_n <= STACK_TAPS {
        let mut stack = [BilinearTap {
            x0: 0,
            x1: 0,
            wx: 0,
        }; STACK_TAPS];
        for (i, tap) in stack[..dst_n].iter_mut().enumerate() {
            *tap = bilinear_tap(i, src_n, dst_n);
        }
        f(&stack[..dst_n]);
    } else {
        let taps: Vec<BilinearTap> = (0..dst_n).map(|i| bilinear_tap(i, src_n, dst_n)).collect();
        f(&taps);
    }
}

/// Resamples a strided single-channel plane directly into a tightly packed destination using
/// pixel-center bilinear filtering (exact 2x2 box average at 2:1 downscale).
fn scale_plane_bilinear(
    src: &[u8],
    src_size: (usize, usize),
    src_stride: usize,
    dst: &mut [u8],
    dst_size: (usize, usize),
) {
    let (src_w, src_h) = src_size;
    let (dst_w, dst_h) = dst_size;
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return;
    }
    with_bilinear_taps(src_w, dst_w, |taps| {
        for (oy, dst_line) in dst.chunks_exact_mut(dst_w).take(dst_h).enumerate() {
            let yt = bilinear_tap(oy, src_h, dst_h);
            let r0 = &src[yt.x0 as usize * src_stride..yt.x0 as usize * src_stride + src_w];
            let r1 = &src[yt.x1 as usize * src_stride..yt.x1 as usize * src_stride + src_w];
            let wy = u32::from(yt.wx);
            let inv_wy = 256 - wy;
            for (out_px, tap) in dst_line.iter_mut().zip(taps) {
                let x0 = tap.x0 as usize;
                let x1 = tap.x1 as usize;
                let wx = u32::from(tap.wx);
                let inv_wx = 256 - wx;
                let top = u32::from(r0[x0]) * inv_wx + u32::from(r0[x1]) * wx;
                let bot = u32::from(r1[x0]) * inv_wx + u32::from(r1[x1]) * wx;
                *out_px = ((top * inv_wy + bot * wy + 32_768) >> 16) as u8;
            }
        }
    });
}

/// Resamples an interleaved NV12 UV plane directly into tightly packed U and V planes using
/// pixel-center bilinear filtering, with zero intermediate plane allocations.
fn scale_nv12_chroma_bilinear(
    chroma: &[u8],
    src_size: (usize, usize),
    chroma_stride: usize,
    u_dst: &mut [u8],
    v_dst: &mut [u8],
    dst_size: (usize, usize),
) {
    let (src_cw, src_ch) = src_size;
    let (dst_cw, dst_ch) = dst_size;
    if src_cw == 0 || src_ch == 0 || dst_cw == 0 || dst_ch == 0 {
        return;
    }
    let row_bytes = src_cw * 2;
    with_bilinear_taps(src_cw, dst_cw, |taps| {
        for ((oy, u_line), v_line) in (0..dst_ch)
            .zip(u_dst.chunks_exact_mut(dst_cw))
            .zip(v_dst.chunks_exact_mut(dst_cw))
        {
            let yt = bilinear_tap(oy, src_ch, dst_ch);
            let r0 =
                &chroma[yt.x0 as usize * chroma_stride..yt.x0 as usize * chroma_stride + row_bytes];
            let r1 =
                &chroma[yt.x1 as usize * chroma_stride..yt.x1 as usize * chroma_stride + row_bytes];
            let wy = u32::from(yt.wx);
            let inv_wy = 256 - wy;
            for ((tap, u_out), v_out) in taps.iter().zip(u_line.iter_mut()).zip(v_line.iter_mut()) {
                let i0 = tap.x0 as usize * 2;
                let i1 = tap.x1 as usize * 2;
                let wx = u32::from(tap.wx);
                let inv_wx = 256 - wx;
                let u_top = u32::from(r0[i0]) * inv_wx + u32::from(r0[i1]) * wx;
                let u_bot = u32::from(r1[i0]) * inv_wx + u32::from(r1[i1]) * wx;
                *u_out = ((u_top * inv_wy + u_bot * wy + 32_768) >> 16) as u8;
                let v_top = u32::from(r0[i0 + 1]) * inv_wx + u32::from(r0[i1 + 1]) * wx;
                let v_bot = u32::from(r1[i0 + 1]) * inv_wx + u32::from(r1[i1 + 1]) * wx;
                *v_out = ((v_top * inv_wy + v_bot * wy + 32_768) >> 16) as u8;
            }
        }
    });
}

/// Deinterleaves one NV12 chroma row (`[U0, V0, U1, V1, ...]`) into separate `u` and `v` rows.
fn deinterleave_uv_row(uv: &[u8], u: &mut [u8], v: &mut [u8]) {
    let count = u.len().min(v.len()).min(uv.len() / 2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        deinterleave_uv_row_neon(&uv[..count * 2], &mut u[..count], &mut v[..count]);
    }
    #[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
    {
        deinterleave_uv_row_scalar(&uv[..count * 2], &mut u[..count], &mut v[..count]);
    }
}

fn deinterleave_uv_row_scalar(uv: &[u8], u: &mut [u8], v: &mut [u8]) {
    let (pairs, _) = uv.as_chunks::<2>();
    for ((pair, u_out), v_out) in pairs.iter().zip(u.iter_mut()).zip(v.iter_mut()) {
        *u_out = pair[0];
        *v_out = pair[1];
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
fn deinterleave_uv_row_neon(uv: &[u8], u: &mut [u8], v: &mut [u8]) {
    use std::arch::aarch64::{vld2q_u8, vst1q_u8};

    let count = u.len().min(v.len()).min(uv.len() / 2);
    let chunks = count / 16;
    let simd_count = chunks * 16;
    if chunks > 0 {
        assert!(uv.len() >= simd_count * 2);
        assert!(u.len() >= simd_count);
        assert!(v.len() >= simd_count);
        let mut src = uv.as_ptr();
        let mut dst_u = u.as_mut_ptr();
        let mut dst_v = v.as_mut_ptr();
        // SAFETY: The assertions above guarantee `uv` holds at least `chunks * 32` readable bytes
        // and `u` and `v` each hold at least `chunks * 16` writable non-aliasing bytes. `vld2q_u8`
        // and `vst1q_u8` accept arbitrary byte alignment on AArch64.
        unsafe {
            for _ in 0..chunks {
                let pair = vld2q_u8(src);
                vst1q_u8(dst_u, pair.0);
                vst1q_u8(dst_v, pair.1);
                src = src.add(32);
                dst_u = dst_u.add(16);
                dst_v = dst_v.add(16);
            }
        }
    }
    if simd_count < count {
        deinterleave_uv_row_scalar(
            &uv[simd_count * 2..count * 2],
            &mut u[simd_count..count],
            &mut v[simd_count..count],
        );
    }
}

/// Validated strided YU12/I420 planes.
struct PlanarSlices<'a> {
    y: &'a [u8],
    u: &'a [u8],
    v: &'a [u8],
    chroma_stride: usize,
}

/// V4L2 YU12 stores Y, U, V in one buffer; chroma rows have half the luma stride.
fn planar_slices(
    data: &[u8],
    width: usize,
    height: usize,
    stride: usize,
) -> Option<PlanarSlices<'_>> {
    if width < 2
        || height < 2
        || !width.is_multiple_of(2)
        || !height.is_multiple_of(2)
        || stride < width
        || !stride.is_multiple_of(2)
    {
        return None;
    }
    let y_len = stride.checked_mul(height)?;
    let chroma_stride = stride / 2;
    let chroma_len = chroma_stride.checked_mul(height / 2)?;
    let total = y_len.checked_add(chroma_len.checked_mul(2)?)?;
    let data = data.get(..total)?;
    Some(PlanarSlices {
        y: &data[..y_len],
        u: &data[y_len..y_len + chroma_len],
        v: &data[y_len + chroma_len..total],
        chroma_stride,
    })
}

/// Validated strided NV12 planes.
struct Nv12Slices<'a> {
    y: &'a [u8],
    chroma: &'a [u8],
    size: (usize, usize),
    chroma_stride: usize,
}

/// V4L2 NV12 stores the Y plane and then interleaved UV rows in one buffer,
/// both with the driver's row stride. Apple's ISP pads its portrait modes'
/// rows (720 wide in 768 bytes), so reading rows `width` apart shears them.
fn nv12_slices(data: &[u8], width: usize, height: usize, stride: usize) -> Option<Nv12Slices<'_>> {
    let (even_w, even_h) = (width & !1, height & !1);
    let chroma_rows = height.div_ceil(2);
    let chroma_stride = stride.max(width.div_ceil(2).checked_mul(2)?);
    let y_len = stride.checked_mul(height)?;
    let total = y_len.checked_add(chroma_stride.checked_mul(chroma_rows)?)?;
    if even_w == 0 || even_h == 0 || stride < width || data.len() < total {
        return None;
    }
    Some(Nv12Slices {
        y: &data[..y_len],
        chroma: &data[y_len..total],
        size: (even_w, even_h),
        chroma_stride,
    })
}

/// Fused V4L2 YU12/I420 → tightly packed I420 in `out` with zero intermediate plane allocations.
fn planar_into(
    data: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    out_size: (usize, usize),
    out: &mut [u8],
) -> bool {
    let Some(planes) = planar_slices(data, width, height, stride) else {
        return false;
    };
    let Some((y_out, u_out, v_out)) = split_out_i420(out, out_size) else {
        return false;
    };
    let (out_w, out_h) = out_size;
    if out_size == (width, height) {
        copy_plane(planes.y, stride, y_out, width, height);
        copy_plane(planes.u, planes.chroma_stride, u_out, width / 2, height / 2);
        copy_plane(planes.v, planes.chroma_stride, v_out, width / 2, height / 2);
    } else {
        scale_plane_bilinear(planes.y, (width, height), stride, y_out, (out_w, out_h));
        scale_plane_bilinear(
            planes.u,
            (width / 2, height / 2),
            planes.chroma_stride,
            u_out,
            (out_w / 2, out_h / 2),
        );
        scale_plane_bilinear(
            planes.v,
            (width / 2, height / 2),
            planes.chroma_stride,
            v_out,
            (out_w / 2, out_h / 2),
        );
    }
    true
}

/// Fused NV12 → tightly packed I420 in `out` with zero intermediate plane allocations.
fn nv12_into(
    data: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    out_size: (usize, usize),
    out: &mut [u8],
) -> bool {
    let Some(planes) = nv12_slices(data, width, height, stride) else {
        return false;
    };
    let Some((y_out, u_out, v_out)) = split_out_i420(out, out_size) else {
        return false;
    };
    let (even_w, even_h) = planes.size;
    let (out_w, out_h) = out_size;
    if out_size == planes.size {
        copy_plane(planes.y, stride, y_out, even_w, even_h);
        let chroma_w = even_w / 2;
        let chroma_h = even_h / 2;
        for ((row, u_line), v_line) in (0..chroma_h)
            .zip(u_out.chunks_exact_mut(chroma_w))
            .zip(v_out.chunks_exact_mut(chroma_w))
        {
            let line =
                &planes.chroma[row * planes.chroma_stride..row * planes.chroma_stride + even_w];
            deinterleave_uv_row(line, u_line, v_line);
        }
    } else {
        scale_plane_bilinear(planes.y, planes.size, stride, y_out, (out_w, out_h));
        scale_nv12_chroma_bilinear(
            planes.chroma,
            (even_w / 2, even_h / 2),
            planes.chroma_stride,
            u_out,
            v_out,
            (out_w / 2, out_h / 2),
        );
    }
    true
}

/// V4L2 YU12 stores Y, U, V in one buffer; chroma rows have half the luma stride.
fn planar_to_i420(data: &[u8], width: usize, height: usize, stride: usize) -> Option<I420> {
    let planes = planar_slices(data, width, height, stride)?;
    let (chroma_w, chroma_h) = (width / 2, height / 2);
    let mut y = vec![0u8; width * height];
    let mut u = vec![0u8; chroma_w * chroma_h];
    let mut v = vec![0u8; chroma_w * chroma_h];
    copy_plane(planes.y, stride, &mut y, width, height);
    copy_plane(planes.u, planes.chroma_stride, &mut u, chroma_w, chroma_h);
    copy_plane(planes.v, planes.chroma_stride, &mut v, chroma_w, chroma_h);
    Some(I420 {
        width,
        height,
        y,
        u,
        v,
    })
}

fn yuyv_to_i420(data: &[u8], width: usize, height: usize) -> Option<I420> {
    let (even_w, even_h) = (width & !1, height & !1);
    if even_w == 0 || even_h == 0 || data.len() < width * height * 2 {
        return None;
    }
    let stride = width * 2;
    let mut y = Vec::with_capacity(even_w * even_h);
    let mut u = Vec::with_capacity(even_w * even_h / 4);
    let mut v = Vec::with_capacity(even_w * even_h / 4);
    for row in 0..even_h {
        let line = &data[row * stride..row * stride + even_w * 2];
        y.extend(line.iter().step_by(2));
        if row % 2 == 0 {
            let next = &data[(row + 1) * stride..(row + 1) * stride + even_w * 2];
            for (pair, below) in line.as_chunks::<4>().0.iter().zip(next.as_chunks::<4>().0) {
                u.push(((u16::from(pair[1]) + u16::from(below[1])) / 2) as u8);
                v.push(((u16::from(pair[3]) + u16::from(below[3])) / 2) as u8);
            }
        }
    }
    Some(I420 {
        width: even_w,
        height: even_h,
        y,
        u,
        v,
    })
}

/// V4L2 NV12 stores the Y plane and then interleaved UV rows in one buffer,
/// both with the driver's row stride. Apple's ISP pads its portrait modes'
/// rows (720 wide in 768 bytes), so reading rows `width` apart shears them.
fn nv12_to_i420(data: &[u8], width: usize, height: usize, stride: usize) -> Option<I420> {
    let planes = nv12_slices(data, width, height, stride)?;
    let (even_w, even_h) = planes.size;
    let mut y = vec![0u8; even_w * even_h];
    copy_plane(planes.y, stride, &mut y, even_w, even_h);
    let (chroma_w, chroma_h) = (even_w / 2, even_h / 2);
    let mut u = vec![0u8; chroma_w * chroma_h];
    let mut v = vec![0u8; chroma_w * chroma_h];
    for ((row, u_line), v_line) in (0..chroma_h)
        .zip(u.chunks_exact_mut(chroma_w))
        .zip(v.chunks_exact_mut(chroma_w))
    {
        let line = &planes.chroma[row * planes.chroma_stride..row * planes.chroma_stride + even_w];
        deinterleave_uv_row(line, u_line, v_line);
    }
    Some(I420 {
        width: even_w,
        height: even_h,
        y,
        u,
        v,
    })
}

/// BT.601 studio range, which is what H.264 decoders assume by default.
fn rgb_to_i420(data: &[u8], width: usize, height: usize, bgr: bool) -> Option<I420> {
    let (even_w, even_h) = (width & !1, height & !1);
    if even_w == 0 || even_h == 0 || data.len() < width * height * 3 {
        return None;
    }
    let pixel = |x: usize, y: usize| {
        let at = (y * width + x) * 3;
        let (r, g, b) = (
            i32::from(data[at]),
            i32::from(data[at + 1]),
            i32::from(data[at + 2]),
        );
        if bgr { (b, g, r) } else { (r, g, b) }
    };
    let luma = |(r, g, b): (i32, i32, i32)| ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
    let mut y = Vec::with_capacity(even_w * even_h);
    for row in 0..even_h {
        for column in 0..even_w {
            y.push(luma(pixel(column, row)).clamp(0, 255) as u8);
        }
    }
    let mut u = Vec::with_capacity(even_w * even_h / 4);
    let mut v = Vec::with_capacity(even_w * even_h / 4);
    for row in (0..even_h).step_by(2) {
        for column in (0..even_w).step_by(2) {
            let mut sum = (0, 0, 0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (r, g, b) = pixel(column + dx, row + dy);
                sum = (sum.0 + r, sum.1 + g, sum.2 + b);
            }
            let (r, g, b) = (sum.0 / 4, sum.1 / 4, sum.2 / 4);
            u.push((((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255) as u8);
            v.push((((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255) as u8);
        }
    }
    Some(I420 {
        width: even_w,
        height: even_h,
        y,
        u,
        v,
    })
}

/// The largest photo the viewfinder takes, either way round.
const PHOTO_BUDGET: (usize, usize) = (1920, 1080);
/// The largest picture the viewfinder shows while it waits, either way round:
/// converting the whole frame each time held a 1080p camera to a few frames a
/// second, so the full frame is converted once, when the photo is taken.
const PREVIEW_BUDGET: (usize, usize) = (960, 540);

/// A camera opened to take a photo, through the same [`Source`] a video call
/// reads. A thread of its own reads it (the platforms' capture objects are
/// not all `Send`) and keeps only the newest frame: as YUV at its full size,
/// for the photo, and as a smaller RGBA picture for the window to show.
/// Dropping it lets the camera go once the frame being read arrives.
pub struct Viewfinder {
    shared: std::sync::Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    stop: std::sync::atomic::AtomicBool,
    latest: std::sync::Mutex<Option<Latest>>,
    error: std::sync::Mutex<Option<String>>,
}

/// The newest frame the camera delivered.
#[derive(Clone)]
struct Latest {
    preview: std::sync::Arc<egui::ColorImage>,
    full: Full,
}

/// A frame at the size the photo is taken at.
#[derive(Clone)]
enum Full {
    /// YUV 4:2:0 as [`Source::read`] writes it, converted only when taken.
    Yuv {
        planes: std::sync::Arc<Vec<u8>>,
        size: (usize, usize),
    },
    /// A picture already in RGBA, as tests and the demo hand over.
    #[cfg(any(test, feature = "demo"))]
    Image(std::sync::Arc<egui::ColorImage>),
}

impl Full {
    fn image(&self) -> egui::ColorImage {
        match self {
            Self::Yuv { planes, size } => {
                let (width, height) = *size;
                let (luma, chroma) = (width * height, (width / 2) * (height / 2));
                crate::video::rgb_image(
                    &planes[..luma],
                    &planes[luma..luma + chroma],
                    &planes[luma + chroma..luma + 2 * chroma],
                    (width, width / 2, width / 2),
                    *size,
                    *size,
                    0,
                )
            }
            #[cfg(any(test, feature = "demo"))]
            Self::Image(image) => (**image).clone(),
        }
    }
}

fn locked<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Shared {
    fn fail(&self, error: String, repaint: &egui::Context) {
        log::warn!("[CAMERA] the viewfinder stopped: {error}");
        *locked(&self.error) = Some(error);
        repaint.request_repaint();
    }
}

impl Viewfinder {
    /// Opens the first camera; every frame it delivers repaints `repaint`.
    pub fn open(repaint: egui::Context) -> Self {
        let shared = std::sync::Arc::new(Shared::default());
        let reader = shared.clone();
        let painter = repaint.clone();
        let spawned = std::thread::Builder::new()
            .name("viewfinder".to_owned())
            .spawn(move || view(&reader, &painter));
        if let Err(error) = spawned {
            shared.fail(error.to_string(), &repaint);
        }
        Self { shared }
    }

    /// A viewfinder showing `frame`, with no camera behind it: tests and the
    /// demo never open a real one.
    #[cfg(any(test, feature = "demo"))]
    pub fn showing(frame: egui::ColorImage) -> Self {
        let frame = std::sync::Arc::new(frame);
        let shared = Shared::default();
        *locked(&shared.latest) = Some(Latest {
            preview: frame.clone(),
            full: Full::Image(frame),
        });
        Self {
            shared: std::sync::Arc::new(shared),
        }
    }

    /// A viewfinder whose camera could not open, for tests and the demo.
    #[cfg(any(test, feature = "demo"))]
    pub fn failed(error: &str) -> Self {
        let shared = Shared::default();
        *locked(&shared.error) = Some(error.to_owned());
        Self {
            shared: std::sync::Arc::new(shared),
        }
    }

    /// The picture to show, once the camera has delivered one.
    pub fn preview(&self) -> Option<std::sync::Arc<egui::ColorImage>> {
        locked(&self.shared.latest)
            .as_ref()
            .map(|latest| latest.preview.clone())
    }

    /// The newest frame at full size, as the photo, while the camera still
    /// delivers: one that stopped keeps a last frame that is not one to take.
    pub fn photo(&self) -> Option<egui::ColorImage> {
        if self.error().is_some() {
            return None;
        }
        let full = locked(&self.shared.latest).as_ref()?.full.clone();
        Some(full.image())
    }

    /// Why the camera could not open or stopped delivering.
    pub fn error(&self) -> Option<String> {
        locked(&self.shared.error).clone()
    }
}

impl Drop for Viewfinder {
    fn drop(&mut self) {
        self.shared
            .stop
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The viewfinder's thread: reads frames until it is dropped.
fn view(shared: &Shared, repaint: &egui::Context) {
    let mut source = match Source::open(None, PHOTO_BUDGET, 30) {
        Ok(source) => source,
        Err(error) => return shared.fail(error, repaint),
    };
    let size = source.size();
    let (width, height) = size;
    let (luma, chroma) = (width * height, (width / 2) * (height / 2));
    let frame_bytes = luma + 2 * chroma;
    let preview = fit_even(size, PREVIEW_BUDGET);
    // Double-buffered via `Arc::try_unwrap` on the replaced frame so steady-state
    // capture reuses two buffers with zero per-frame allocations or zero-fills.
    let mut scratch: Option<Vec<u8>> = None;
    while !shared.stop.load(std::sync::atomic::Ordering::Relaxed) {
        let mut planes = scratch.take().unwrap_or_else(|| vec![0u8; frame_bytes]);
        match source.read(&mut planes, size) {
            Read::Frame(_) => {}
            Read::Idle => {
                scratch = Some(planes);
                continue;
            }
            Read::Ended => {
                shared.fail("the camera stopped delivering frames".to_owned(), repaint);
                break;
            }
        }
        let image = crate::video::rgb_image(
            &planes[..luma],
            &planes[luma..luma + chroma],
            &planes[luma + chroma..],
            (width, width / 2, width / 2),
            size,
            preview,
            0,
        );
        let previous = locked(&shared.latest).replace(Latest {
            preview: std::sync::Arc::new(image),
            full: Full::Yuv {
                planes: std::sync::Arc::new(planes),
                size,
            },
        });
        scratch = previous
            .and_then(|old| match old.full {
                Full::Yuv { planes, .. } => std::sync::Arc::try_unwrap(planes).ok(),
                #[cfg(any(test, feature = "demo"))]
                Full::Image(_) => None,
            })
            .filter(|buffer| buffer.len() == frame_bytes);
        repaint.request_repaint();
    }
    source.stop();
}

/// Video4Linux, read in Rust through linuxvideo.
#[cfg(target_os = "linux")]
mod backend {
    use super::{Mode, Pixel};
    use linuxvideo::format::{FrameIntervals, FrameSizes, PixFormat, PixelFormat};
    use linuxvideo::{BufType, CapabilityFlags, Device, Fract};

    fn pixel(format: PixelFormat) -> Option<Pixel> {
        match &format.as_fourcc() {
            b"YU12" => Some(Pixel::I420),
            b"NV12" => Some(Pixel::Nv12),
            b"YUYV" => Some(Pixel::Yuyv),
            b"MJPG" | b"JPEG" => Some(Pixel::Mjpeg),
            b"RGB3" => Some(Pixel::Rgb),
            b"BGR3" => Some(Pixel::Bgr),
            b"GREY" => Some(Pixel::Gray),
            _ => None,
        }
    }

    fn fourcc(pixel: Pixel) -> PixelFormat {
        PixelFormat::from_fourcc(*match pixel {
            Pixel::I420 => b"YU12",
            Pixel::Nv12 => b"NV12",
            Pixel::Yuyv => b"YUYV",
            Pixel::Mjpeg => b"MJPG",
            Pixel::Rgb => b"RGB3",
            Pixel::Bgr => b"BGR3",
            Pixel::Gray => b"GREY",
        })
    }

    /// Frames a second from a frame interval.
    fn rate(interval: &Fract) -> u32 {
        if interval.numerator() == 0 {
            0
        } else {
            interval.denominator() / interval.numerator()
        }
    }

    /// The video capture nodes, named by their card. A camera's metadata node
    /// does not capture video and is left out.
    pub fn list() -> Vec<(String, String)> {
        let Ok(devices) = linuxvideo::list() else {
            return Vec::new();
        };
        let mut found: Vec<(String, String)> = devices
            .flatten()
            .filter_map(|device| {
                let capabilities = device.capabilities().ok()?;
                if !capabilities
                    .device_capabilities()
                    .contains(CapabilityFlags::VIDEO_CAPTURE)
                {
                    return None;
                }
                let path = device.path().ok()?;
                Some((
                    path.to_string_lossy().into_owned(),
                    capabilities.card().to_owned(),
                ))
            })
            .collect();
        found.sort();
        found
    }

    /// Every mode the device lists in a layout this module reads.
    fn modes(device: &Device, budget: (usize, usize)) -> Vec<Mode> {
        let mut modes = Vec::new();
        for description in device.formats(BufType::VIDEO_CAPTURE).flatten() {
            let format = description.pixel_format();
            let Some(pixel) = pixel(format) else {
                continue;
            };
            let sizes: Vec<(u32, u32)> = match device.frame_sizes(format) {
                Ok(FrameSizes::Discrete(sizes)) => sizes
                    .iter()
                    .map(|size| (size.width(), size.height()))
                    .collect(),
                // A camera that takes any size within a range is asked for
                // the budget, inside its range.
                Ok(range) => vec![(
                    (budget.0 as u32).clamp(range.min_width(), range.max_width()),
                    (budget.1 as u32).clamp(range.min_height(), range.max_height()),
                )],
                Err(_) => continue,
            };
            for (width, height) in sizes {
                let fps = match device.frame_intervals(format, width, height) {
                    Ok(FrameIntervals::Discrete(intervals)) => intervals
                        .iter()
                        .map(|interval| rate(interval.fract()))
                        .max()
                        .unwrap_or(0),
                    Ok(FrameIntervals::Stepwise(range) | FrameIntervals::Continuous(range)) => {
                        rate(range.min())
                    }
                    // A driver that will not say is taken at its word later.
                    Err(_) => 30,
                };
                modes.push(Mode {
                    width,
                    height,
                    fps,
                    pixel,
                });
            }
        }
        modes
    }

    pub struct Camera {
        stream: linuxvideo::stream::ReadStream,
        stride: usize,
        mode: Mode,
    }

    impl Camera {
        pub fn open(id: &str, budget: (usize, usize), fps: u32) -> Result<Self, String> {
            let device = Device::open(id)
                .map_err(|error| format!("the camera could not be opened: {error}"))?;
            let chosen = super::choose_mode(&modes(&device, budget), budget, fps)
                .ok_or_else(|| "the camera offers no picture format ZapFast reads".to_owned())?;
            let capture = device
                .video_capture(PixFormat::new(
                    chosen.width,
                    chosen.height,
                    fourcc(chosen.pixel),
                ))
                .map_err(|error| format!("the camera refused the format: {error}"))?;
            // The driver may have adjusted what was asked for.
            let granted = capture.format();
            let stride = granted.bytes_per_line() as usize;
            let mode = Mode {
                width: granted.width(),
                height: granted.height(),
                fps: chosen.fps,
                pixel: pixel(granted.pixel_format())
                    .ok_or_else(|| "the camera chose a format ZapFast does not read".to_owned())?,
            };
            let fps = match capture.set_frame_interval(Fract::new(1, fps.max(1))) {
                Ok(interval) => rate(&interval),
                Err(_) => mode.fps,
            };
            let stream = capture
                .into_stream()
                .map_err(|error| format!("the camera could not start: {error}"))?;
            Ok(Self {
                stream,
                stride,
                mode: Mode { fps, ..mode },
            })
        }

        pub fn mode(&self) -> Mode {
            self.mode
        }

        /// Waits for a frame and hands it to `convert`.
        pub fn read<R>(
            &mut self,
            convert: impl FnOnce(Pixel, &[u8], usize, usize, usize) -> R,
        ) -> Result<R, String> {
            let mode = self.mode;
            let mut convert = Some(convert);
            loop {
                let result = self
                    .stream
                    .dequeue(|view| {
                        if view.is_error() {
                            return Ok(None);
                        }
                        let convert = convert.take().expect("converted once");
                        Ok(Some(convert(
                            mode.pixel,
                            &view,
                            mode.width as usize,
                            mode.height as usize,
                            self.stride,
                        )))
                    })
                    .map_err(|error| error.to_string())?;
                if let Some(result) = result {
                    return Ok(result);
                }
            }
        }

        /// Linux stops the stream when the source is dropped.
        pub fn stop(&mut self) {}
    }
    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn yu12_is_a_readable_capture_format() {
            let format = PixelFormat::from_fourcc(*b"YU12");
            assert_eq!(pixel(format), Some(Pixel::I420));
            assert_eq!(fourcc(Pixel::I420), format);
        }
    }
}

/// AVFoundation on macOS and Media Foundation on Windows, through nokhwa.
#[cfg(not(target_os = "linux"))]
mod backend {
    use super::{Mode, Pixel};
    use nokhwa::utils::{
        ApiBackend, CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType,
        Resolution,
    };

    /// The layouts this module reads, as nokhwa names them.
    static READABLE: [FrameFormat; 6] = [
        FrameFormat::NV12,
        FrameFormat::YUYV,
        FrameFormat::MJPEG,
        FrameFormat::RAWRGB,
        FrameFormat::RAWBGR,
        FrameFormat::GRAY,
    ];

    /// How long a person is given to answer macOS's camera permission prompt.
    #[cfg(target_os = "macos")]
    const PERMISSION_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

    fn pixel(format: FrameFormat) -> Pixel {
        match format {
            FrameFormat::NV12 => Pixel::Nv12,
            FrameFormat::YUYV => Pixel::Yuyv,
            FrameFormat::MJPEG => Pixel::Mjpeg,
            FrameFormat::RAWRGB => Pixel::Rgb,
            FrameFormat::RAWBGR => Pixel::Bgr,
            FrameFormat::GRAY => Pixel::Gray,
        }
    }

    fn frame_format(pixel: Pixel) -> &'static FrameFormat {
        let at = match pixel {
            Pixel::I420 => unreachable!("YU12 is only enumerated by the Linux backend"),
            Pixel::Nv12 => 0,
            Pixel::Yuyv => 1,
            Pixel::Mjpeg => 2,
            Pixel::Rgb => 3,
            Pixel::Bgr => 4,
            Pixel::Gray => 5,
        };
        &READABLE[at]
    }

    pub fn list() -> Vec<(String, String)> {
        match nokhwa::query(ApiBackend::Auto) {
            Ok(found) => found
                .into_iter()
                .map(|info| (info.index().to_string(), info.human_name()))
                .collect(),
            Err(error) => {
                log::warn!("[CALL] the cameras could not be listed: {error}");
                Vec::new()
            }
        }
    }

    /// Asks macOS for the camera, once, and waits for the answer.
    #[cfg(target_os = "macos")]
    fn authorize() -> Result<(), String> {
        if nokhwa::nokhwa_check() {
            return Ok(());
        }
        let (answer, answered) = std::sync::mpsc::channel();
        let answer = std::sync::Mutex::new(answer);
        nokhwa::nokhwa_initialize(move |granted| {
            if let Ok(answer) = answer.lock() {
                let _ = answer.send(granted);
            }
        });
        match answered.recv_timeout(PERMISSION_WAIT) {
            Ok(true) => Ok(()),
            Ok(false) => Err("macOS did not allow ZapFast to use the camera".to_owned()),
            Err(_) => Err("macOS did not answer whether the camera may be used".to_owned()),
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn authorize() -> Result<(), String> {
        Ok(())
    }

    /// Opens the device in a format nokhwa can set. On macOS nokhwa lists both
    /// ends of each frame-rate range but only sets a range's maximum, so a
    /// FaceTime camera (15 to 30 fps) refuses the first listed format, its
    /// 15 fps end. The highest frame rate is always a range's maximum.
    fn first_open(index: &CameraIndex) -> Result<nokhwa::Camera, String> {
        let kinds: &[RequestedFormatType] = if cfg!(target_os = "macos") {
            &[
                RequestedFormatType::AbsoluteHighestFrameRate,
                RequestedFormatType::None,
            ]
        } else {
            &[RequestedFormatType::None]
        };
        let mut failure = String::new();
        for &kind in kinds {
            let request = RequestedFormat::with_formats(kind, &READABLE);
            match nokhwa::Camera::new(index.clone(), request) {
                Ok(camera) => return Ok(camera),
                Err(error) => {
                    log::debug!("[CALL] the camera refused {kind}: {error}");
                    failure = error.to_string();
                }
            }
        }
        Err(format!("the camera could not be opened: {failure}"))
    }

    /// The modes the backend can switch to. On macOS that is each format at
    /// its highest frame rate, for the reason given at [`first_open`].
    #[cfg(target_os = "macos")]
    pub(super) fn settable(mut modes: Vec<Mode>) -> Vec<Mode> {
        let highest = |of: &Mode, modes: &[Mode]| {
            modes
                .iter()
                .filter(|other| {
                    (other.width, other.height, other.pixel) == (of.width, of.height, of.pixel)
                })
                .map(|other| other.fps)
                .max()
                .unwrap_or(of.fps)
        };
        let all = modes.clone();
        modes.retain(|mode| mode.fps == highest(mode, &all));
        modes
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn settable(modes: Vec<Mode>) -> Vec<Mode> {
        modes
    }

    pub struct Camera {
        camera: nokhwa::Camera,
        mode: Mode,
    }

    impl Camera {
        pub fn open(id: &str, budget: (usize, usize), fps: u32) -> Result<Self, String> {
            authorize()?;
            // The id is what `list` wrote: a number for an index, else the
            // platform's own identifier.
            let index = match id.parse::<u32>() {
                Ok(number) => CameraIndex::Index(number),
                Err(_) => CameraIndex::String(id.to_owned()),
            };
            let mut camera = first_open(&index)?;
            let modes: Vec<Mode> = settable(
                camera
                    .compatible_camera_formats()
                    .map_err(|error| format!("the camera's formats could not be read: {error}"))?
                    .into_iter()
                    .map(|format| Mode {
                        width: format.resolution().width(),
                        height: format.resolution().height(),
                        fps: format.frame_rate(),
                        pixel: pixel(format.format()),
                    })
                    .collect(),
            );
            if let Some(chosen) = super::choose_mode(&modes, budget, fps) {
                let format = CameraFormat::new(
                    Resolution::new(chosen.width, chosen.height),
                    *frame_format(chosen.pixel),
                    chosen.fps,
                );
                let exact = RequestedFormat::with_formats(
                    RequestedFormatType::Exact(format),
                    std::slice::from_ref(frame_format(chosen.pixel)),
                );
                if let Err(error) = camera.set_camera_requset(exact) {
                    log::warn!("[CALL] the camera kept its own format: {error}");
                }
            }
            camera
                .open_stream()
                .map_err(|error| format!("the camera could not start: {error}"))?;
            let format = camera.camera_format();
            let mode = Mode {
                width: format.resolution().width(),
                height: format.resolution().height(),
                fps: format.frame_rate(),
                pixel: pixel(format.format()),
            };
            Ok(Self { camera, mode })
        }

        pub fn mode(&self) -> Mode {
            self.mode
        }

        /// Waits for a frame and hands it to `convert`.
        pub fn read<R>(
            &mut self,
            convert: impl FnOnce(Pixel, &[u8], usize, usize, usize) -> R,
        ) -> Result<R, String> {
            let frame = self.camera.frame().map_err(|error| error.to_string())?;
            let resolution = frame.resolution();
            Ok(convert(
                pixel(frame.source_frame_format()),
                frame.buffer(),
                resolution.width() as usize,
                resolution.height() as usize,
                resolution.width() as usize,
            ))
        }

        pub fn stop(&mut self) {
            if let Err(error) = self.camera.stop_stream() {
                log::debug!("[CALL] the camera stream did not stop cleanly: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    /// The photo is the newest frame converted at its full size, while the
    /// preview stays the smaller picture; a camera that stopped gives none.
    #[test]
    fn a_viewfinder_takes_its_photo_from_the_full_frame() {
        let (width, height) = (4, 2);
        let mut planes = vec![200u8; width * height];
        planes.extend(vec![128u8; 2 * (width / 2) * (height / 2)]);
        let viewfinder = Viewfinder::showing(egui::ColorImage::filled([2, 1], egui::Color32::RED));
        *locked(&viewfinder.shared.latest) = Some(Latest {
            preview: std::sync::Arc::new(egui::ColorImage::filled([2, 1], egui::Color32::RED)),
            full: Full::Yuv {
                planes: std::sync::Arc::new(planes),
                size: (width, height),
            },
        });
        assert_eq!(viewfinder.preview().unwrap().resolution(), [2, 1]);
        let photo = viewfinder.photo().unwrap();
        assert_eq!(photo.resolution(), [4, 2]);
        let [r, g, b, _] = photo.pixels()[0].to_array();
        assert!(r == g && g == b && r > 180, "grey from neutral chroma");
        *locked(&viewfinder.shared.error) = Some("gone".to_owned());
        assert!(viewfinder.photo().is_none());
    }

    use super::*;

    #[test]
    fn yu12_keeps_luma_and_separate_chroma_planes() {
        let data = [1, 2, 3, 4, 5, 6, 7, 8, 40, 50, 180, 200];
        let picture = to_i420(Pixel::I420, &data, 4, 2).unwrap();
        assert_eq!(picture.y, data[..8]);
        assert_eq!(picture.u, [40, 50]);
        assert_eq!(picture.v, [180, 200]);
        let mut out = [0; 12];
        picture.scale_into((4, 2), &mut out);
        assert_eq!(out, data);
    }

    #[test]
    fn yu12_skips_padding_in_each_plane() {
        let data = [1, 2, 99, 99, 3, 4, 99, 99, 50, 99, 200, 99];
        let picture = planar_to_i420(&data, 2, 2, 4).unwrap();
        assert_eq!(picture.y, [1, 2, 3, 4]);
        assert_eq!(picture.u, [50]);
        assert_eq!(picture.v, [200]);
    }

    #[test]
    fn yu12_preserves_multiple_chroma_rows_with_padding() {
        let mut data = Vec::new();
        for row in 0..4u8 {
            data.extend([row; 4]);
            data.extend([99; 4]);
        }
        for row in [[40, 41], [42, 43], [180, 181], [182, 183]] {
            data.extend(row);
            data.extend([99; 2]);
        }
        let picture = planar_to_i420(&data, 4, 4, 8).unwrap();
        assert_eq!(picture.y, [0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3]);
        assert_eq!(picture.u, [40, 41, 42, 43]);
        assert_eq!(picture.v, [180, 181, 182, 183]);
    }

    #[test]
    fn yu12_refuses_short_frames_and_invalid_layouts() {
        for length in 0..12 {
            assert!(planar_to_i420(&[0; 12][..length], 2, 2, 4).is_none());
        }
        for (width, height, stride) in [
            (0, 2, 2),
            (2, 0, 2),
            (3, 2, 4),
            (2, 3, 2),
            (4, 2, 2),
            (2, 2, 3),
            (2, 2, usize::MAX - 1),
        ] {
            assert!(planar_to_i420(&[0; 32], width, height, stride).is_none());
        }
    }

    #[test]
    fn an_iriun_only_mode_is_usable_without_a_format_fallback() {
        let mode = Mode {
            width: 1280,
            height: 720,
            fps: 30,
            pixel: Pixel::I420,
        };
        assert_eq!(choose_mode(&[mode], (1280, 720), 25), Some(mode));
    }

    #[test]
    #[ignore = "opens the real camera; run manually with Iriun connected"]
    fn hardware_yu12_capture_encodes_and_decodes() {
        use openh264::formats::YUVSource as _;
        let mut source = Source::open(None, (1280, 720), 25).expect("camera opens");
        assert_eq!(
            source.camera.mode().pixel,
            Pixel::I420,
            "select a YU12 camera"
        );
        let (width, height) = source.size();
        let mut frame = vec![0; width * height * 3 / 2];
        let mut encoder = openh264::encoder::Encoder::new().unwrap();
        let mut decoder = openh264::decoder::Decoder::new().unwrap();
        for _ in 0..3 {
            assert!(matches!(
                source.read(&mut frame, (width, height)),
                Read::Frame(_)
            ));
            let (y, chroma) = frame.split_at(width * height);
            let (u, v) = chroma.split_at(width * height / 4);
            let picture = openh264::formats::YUVSlices::new(
                (y, u, v),
                (width, height),
                (width, width / 2, width / 2),
            );
            let unit = encoder.encode(&picture).expect("frame encodes").to_vec();
            assert!(!unit.is_empty());
            let decoded = decoder
                .decode(&unit)
                .expect("frame decodes")
                .expect("whole picture");
            assert_eq!(decoded.dimensions(), (width, height));
        }
        source.stop();
        eprintln!(
            "Captured, encoded and decoded 3 YU12 frames at {width}x{height}; no images saved"
        );
    }

    #[test]
    fn yuyv_keeps_every_luma_sample_and_averages_chroma_down() {
        // Two by two: Y0 U Y1 V on each row.
        let data = [10, 100, 20, 200, 30, 110, 40, 210];
        let picture = to_i420(Pixel::Yuyv, &data, 2, 2).unwrap();
        assert_eq!(picture.y, [10, 20, 30, 40]);
        assert_eq!(picture.u, [105]);
        assert_eq!(picture.v, [205]);
    }

    #[test]
    fn nv12_splits_its_interleaved_chroma() {
        let data = [1, 2, 3, 4, 50, 60];
        let picture = to_i420(Pixel::Nv12, &data, 2, 2).unwrap();
        assert_eq!(picture.y, [1, 2, 3, 4]);
        assert_eq!(picture.u, [50]);
        assert_eq!(picture.v, [60]);
    }

    #[test]
    fn nv12_skips_padding_in_luma_and_chroma_rows() {
        // A 2x2 picture in rows of 4 bytes, the last 2 of each padding.
        let data = [1, 2, 0, 0, 3, 4, 0, 0, 50, 60, 0, 0];
        let picture = nv12_to_i420(&data, 2, 2, 4).unwrap();
        assert_eq!(picture.y, [1, 2, 3, 4]);
        assert_eq!(picture.u, [50]);
        assert_eq!(picture.v, [60]);
    }

    #[test]
    fn nv12_keeps_every_chroma_row_with_padding() {
        // A 2x4 picture, as Apple's ISP pads its portrait modes.
        let data = [
            1, 2, 0, 0, 3, 4, 0, 0, 5, 6, 0, 0, 7, 8, 0, 0, // Y
            50, 60, 0, 0, 51, 61, 0, 0, // UV
        ];
        let picture = nv12_to_i420(&data, 2, 4, 4).unwrap();
        assert_eq!(picture.y, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(picture.u, [50, 51]);
        assert_eq!(picture.v, [60, 61]);
    }

    #[test]
    fn nv12_refuses_short_frames_and_strides_narrower_than_the_picture() {
        assert!(nv12_to_i420(&[1, 2, 0, 0, 3, 4, 0, 0, 50, 60], 2, 2, 4).is_none());
        assert!(nv12_to_i420(&[1, 2, 3, 4, 50, 60], 2, 2, 1).is_none());
        assert!(nv12_to_i420(&[], usize::MAX, 2, usize::MAX).is_none());
    }

    #[test]
    fn white_and_black_land_at_the_ends_of_studio_range() {
        let white = to_i420(Pixel::Rgb, &[255; 12], 2, 2).unwrap();
        assert!(white.y.iter().all(|&y| y == 235), "{:?}", white.y);
        assert_eq!(white.u, [128]);
        let black = to_i420(Pixel::Bgr, &[0; 12], 2, 2).unwrap();
        assert!(black.y.iter().all(|&y| y == 16));
    }

    #[test]
    fn a_jpeg_frame_is_decoded() {
        let mut jpeg = Vec::new();
        image::RgbImage::from_pixel(4, 2, image::Rgb([200, 200, 200]))
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        let picture = to_i420(Pixel::Mjpeg, &jpeg, 4, 2).unwrap();
        assert_eq!((picture.width, picture.height), (4, 2));
        assert_eq!(picture.u.len(), 2);
    }

    #[test]
    fn an_odd_or_short_frame_is_cropped_or_refused() {
        let picture = to_i420(Pixel::Gray, &[7; 15], 5, 3).unwrap();
        assert_eq!((picture.width, picture.height), (4, 2));
        assert!(to_i420(Pixel::Yuyv, &[0; 4], 2, 2).is_none());
    }

    #[test]
    fn a_frame_is_scaled_into_the_delivered_size() {
        let picture = I420 {
            width: 4,
            height: 4,
            y: (0..16).collect(),
            u: vec![1, 2, 3, 4],
            v: vec![5, 6, 7, 8],
        };
        let mut out = vec![0; 2 * 2 + 2];
        picture.scale_into((2, 2), &mut out);
        assert_eq!(out, [0, 2, 8, 10, 1, 5]);
    }

    #[test]
    fn the_size_fits_the_budget_either_way_round_without_upscaling() {
        assert_eq!(fit_even((1920, 1080), (1280, 720)), (1280, 720));
        assert_eq!(fit_even((1080, 1920), (1280, 720)), (720, 1280));
        assert_eq!(fit_even((640, 480), (1280, 720)), (640, 480));
        assert_eq!(fit_even((641, 481), (1280, 720)), (640, 480));
    }

    #[test]
    fn an_implausibly_low_reported_rate_is_planned_as_thirty() {
        assert_eq!(granted_fps(0), 30);
        assert_eq!(granted_fps(1), 30);
        assert_eq!(granted_fps(4), 30);
        assert_eq!(granted_fps(5), 5);
        assert_eq!(granted_fps(15), 15);
    }

    #[test]
    fn a_call_asks_for_the_largest_mode_that_fits_at_a_usable_rate() {
        let mode = |width, height, pixel, fps| Mode {
            width,
            height,
            fps,
            pixel,
        };
        let modes = [
            mode(1920, 1080, Pixel::Mjpeg, 30),
            mode(1280, 720, Pixel::Mjpeg, 30),
            mode(1280, 720, Pixel::Yuyv, 10),
            mode(640, 480, Pixel::Yuyv, 30),
        ];
        let chosen = choose_mode(&modes, (1280, 720), 20).unwrap();
        assert_eq!((chosen.width, chosen.height), (1280, 720));
        assert_eq!(chosen.pixel, Pixel::Mjpeg, "YUYV at 10 fps is too slow");
        // Raw YUV wins a tie.
        let tie = [
            mode(640, 480, Pixel::Mjpeg, 30),
            mode(640, 480, Pixel::Yuyv, 30),
        ];
        assert_eq!(
            choose_mode(&tie, (1280, 720), 20).unwrap().pixel,
            Pixel::Yuyv
        );
        // A camera with only bigger pictures gives its smallest.
        let big = [
            mode(3840, 2160, Pixel::Mjpeg, 30),
            mode(1920, 1080, Pixel::Mjpeg, 30),
        ];
        assert_eq!(choose_mode(&big, (1280, 720), 20).unwrap().width, 1920);
        // A portrait camera fits the budget turned upright.
        let upright = [mode(720, 1280, Pixel::Nv12, 30)];
        assert_eq!(choose_mode(&upright, (1280, 720), 20).unwrap().height, 1280);
    }

    /// A MacBook's FaceTime camera lists each size at 15 and 30 fps, but
    /// AVFoundation through nokhwa only accepts 30, the top of the range.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_offers_only_the_top_of_each_frame_rate_range() {
        let mode = |width, height, fps| Mode {
            width,
            height,
            fps,
            pixel: Pixel::Yuyv,
        };
        let listed = vec![
            mode(1920, 1080, 15),
            mode(1920, 1080, 30),
            mode(1280, 720, 15),
            mode(1280, 720, 30),
        ];
        let settable = backend::settable(listed);
        assert_eq!(settable, [mode(1920, 1080, 30), mode(1280, 720, 30)]);
        let chosen = choose_mode(&settable, (1280, 720), 15).unwrap();
        assert_eq!(chosen, mode(1280, 720, 30));
    }

    #[test]
    fn nv12_fused_conversion_matches_scalar_across_widths_and_strides() {
        // Direct row deinterleave across 0..=67 UV pairs (covers sub-16, exact 16/32/64, and tails).
        for count in 0..=67usize {
            let uv: Vec<u8> = (0..count * 2)
                .map(|i| ((i * 37 + 13) & 0xFF) as u8)
                .collect();
            let mut u_fast = vec![0xAA; count];
            let mut v_fast = vec![0x55; count];
            let mut u_ref = vec![0xAA; count];
            let mut v_ref = vec![0x55; count];
            deinterleave_uv_row(&uv, &mut u_fast, &mut v_fast);
            deinterleave_uv_row_scalar(&uv, &mut u_ref, &mut v_ref);
            assert_eq!(u_fast, u_ref, "U mismatch for count={count}");
            assert_eq!(v_fast, v_ref, "V mismatch for count={count}");
        }

        // Full fused NV12 -> packed I420 across odd/even/non-multiple-of-16 widths and padded strides.
        for (width, height, stride) in [
            (2usize, 2usize, 2usize),
            (3, 3, 4),
            (4, 2, 8),
            (30, 4, 32),
            (32, 4, 32),
            (34, 4, 40),
            (35, 5, 40),
            (66, 6, 72),
            (720, 4, 768),
        ] {
            let even_w = width & !1;
            let even_h = height & !1;
            let chroma_rows = height.div_ceil(2);
            let chroma_stride = stride.max(width.div_ceil(2) * 2);
            let y_len = stride * height;
            let total = y_len + chroma_stride * chroma_rows;
            let data: Vec<u8> = (0..total).map(|i| ((i * 29 + 7) & 0xFF) as u8).collect();

            // Pure scalar reference.
            let mut expected = Vec::with_capacity(even_w * even_h * 3 / 2);
            for row in 0..even_h {
                expected.extend_from_slice(&data[row * stride..row * stride + even_w]);
            }
            let chroma = &data[y_len..];
            for row in 0..even_h / 2 {
                let line = &chroma[row * chroma_stride..row * chroma_stride + even_w];
                for pair in line.as_chunks::<2>().0 {
                    expected.push(pair[0]);
                }
            }
            for row in 0..even_h / 2 {
                let line = &chroma[row * chroma_stride..row * chroma_stride + even_w];
                for pair in line.as_chunks::<2>().0 {
                    expected.push(pair[1]);
                }
            }

            let mut actual = vec![0xEE; even_w * even_h * 3 / 2];
            assert!(nv12_into(
                &data,
                width,
                height,
                stride,
                (even_w, even_h),
                &mut actual
            ));
            assert_eq!(
                actual, expected,
                "fused NV12 mismatch for {width}x{height} stride={stride}"
            );
        }

        // Invalid / short inputs return false cleanly.
        let mut out = [0u8; 6];
        assert!(!nv12_into(&[0; 5], 2, 2, 2, (2, 2), &mut out));
        assert!(!nv12_into(&[0; 6], 2, 2, 2, (2, 2), &mut out[..5]));
        assert!(!nv12_into(&[0; 6], 2, 2, 2, (3, 2), &mut out));
        assert!(!nv12_into(&[0; 6], 1, 2, 2, (2, 2), &mut out));
    }

    #[test]
    fn planar_fused_conversion_matches_planar_to_i420_and_rejects_invalid_layouts() {
        for (width, height, stride) in [(2usize, 2usize, 2usize), (4, 4, 8), (34, 6, 40)] {
            let y_len = stride * height;
            let c_len = (stride / 2) * (height / 2);
            let data: Vec<u8> = (0..y_len + 2 * c_len)
                .map(|i| ((i * 31 + 11) & 0xFF) as u8)
                .collect();
            let picture = planar_to_i420(&data, width, height, stride).unwrap();
            let mut expected = vec![0u8; width * height * 3 / 2];
            picture.scale_into((width, height), &mut expected);

            let mut actual = vec![0xCC; width * height * 3 / 2];
            assert!(planar_into(
                &data,
                width,
                height,
                stride,
                (width, height),
                &mut actual
            ));
            assert_eq!(
                actual, expected,
                "fused planar mismatch for {width}x{height} stride={stride}"
            );
        }

        let mut out = [0u8; 6];
        assert!(!planar_into(&[0; 5], 2, 2, 2, (2, 2), &mut out));
        assert!(!planar_into(&[0; 12], 3, 2, 4, (2, 2), &mut out));
        assert!(!planar_into(&[0; 12], 2, 2, 3, (2, 2), &mut out));
        assert!(!planar_into(&[0; 6], 2, 2, 2, (3, 2), &mut out));
        assert!(!planar_into(&[0; 6], 2, 2, 2, (2, 2), &mut out[..5]));
    }

    #[test]
    fn fused_downscale_averages_smoothly_instead_of_dropping_alternate_pixels() {
        // 4x4 checkerboard luma (0 and 200 alternating) with padded stride=6:
        // nearest-neighbor 4x4 -> 2x2 drops all 200s and yields [0, 0, 0, 0];
        // pixel-center bilinear averages every 2x2 block to 100.
        let mut nv12 = Vec::new();
        let rows = [
            [0u8, 200, 0, 200, 99, 99],
            [200, 0, 200, 0, 99, 99],
            [0, 200, 0, 200, 99, 99],
            [200, 0, 200, 0, 99, 99],
        ];
        for row in rows {
            nv12.extend_from_slice(&row);
        }
        // 2x2 chroma (stride=6): U = [40, 80; 120, 160] -> avg 100, V = [10, 30; 50, 70] -> avg 40.
        nv12.extend_from_slice(&[40, 10, 80, 30, 99, 99]);
        nv12.extend_from_slice(&[120, 50, 160, 70, 99, 99]);

        let mut nv12_out = [0u8; 6];
        assert!(nv12_into(&nv12, 4, 4, 6, (2, 2), &mut nv12_out));
        assert_eq!(nv12_out, [100, 100, 100, 100, 100, 40]);

        // Equivalent strided YU12/I420 frame produces the exact same downscaled output.
        let mut i420 = Vec::new();
        for row in rows {
            i420.extend_from_slice(&row);
        }
        i420.extend_from_slice(&[40, 80, 99, 120, 160, 99]);
        i420.extend_from_slice(&[10, 30, 99, 50, 70, 99]);
        let mut i420_out = [0u8; 6];
        assert!(planar_into(&i420, 4, 4, 6, (2, 2), &mut i420_out));
        assert_eq!(i420_out, nv12_out);

        // Non-integer 1.5x downscale (6x4 -> 4x2) on a linear horizontal gradient matches across
        // NV12 and I420 and remains strictly monotonic.
        let mut grad_nv12 = Vec::new();
        let mut grad_i420 = Vec::new();
        for row in 0..4u8 {
            let line: Vec<u8> = (0..6u8).map(|col| 20 + col * 30 + row * 4).collect();
            grad_nv12.extend_from_slice(&line);
            grad_i420.extend_from_slice(&line);
        }
        let u_plane = [60u8, 100, 140, 80, 120, 160];
        let v_plane = [180u8, 140, 100, 200, 160, 120];
        for (&u, &v) in u_plane.iter().zip(&v_plane) {
            grad_nv12.push(u);
            grad_nv12.push(v);
        }
        grad_i420.extend_from_slice(&u_plane);
        grad_i420.extend_from_slice(&v_plane);

        let mut scaled_nv12 = [0u8; 12];
        let mut scaled_i420 = [0u8; 12];
        assert!(nv12_into(&grad_nv12, 6, 4, 6, (4, 2), &mut scaled_nv12));
        assert!(planar_into(&grad_i420, 6, 4, 6, (4, 2), &mut scaled_i420));
        assert_eq!(scaled_nv12, scaled_i420);
        // Each output row increases smoothly across the 4 output columns.
        assert!(scaled_nv12[0..4].windows(2).all(|w| w[0] < w[1]));
        assert!(scaled_nv12[4..8].windows(2).all(|w| w[0] < w[1]));

        // Odd-dimension NV12 frame (7x5 -> crops to 6x4 -> downscales to 4x2) matches 6x4 directly.
        let mut odd_nv12 = Vec::new();
        for row in 0..4u8 {
            odd_nv12.extend((0..6u8).map(|col| 20 + col * 30 + row * 4));
            odd_nv12.push(0xFF); // cropped odd column
            odd_nv12.push(0xEE); // stride padding (stride = 8)
        }
        odd_nv12.extend([0xDD; 8]); // cropped odd 5th row
        for row in 0..2 {
            for col in 0..3 {
                odd_nv12.push(u_plane[row * 3 + col]);
                odd_nv12.push(v_plane[row * 3 + col]);
            }
            odd_nv12.extend([0xCC; 2]); // stride padding to 8
        }
        odd_nv12.extend([0xBB; 8]); // 3rd chroma row for height=5
        let mut scaled_odd = [0u8; 12];
        assert!(nv12_into(&odd_nv12, 7, 5, 8, (4, 2), &mut scaled_odd));
        assert_eq!(scaled_odd, scaled_nv12);
    }

    #[test]
    fn rgb_and_bgr_odd_frames_crop_and_scale_consistently() {
        // 5x3 constant colour (crops to 4x2, then scales to 2x2).
        let mut rgb = Vec::with_capacity(5 * 3 * 3);
        let mut bgr = Vec::with_capacity(5 * 3 * 3);
        for _ in 0..15 {
            rgb.extend_from_slice(&[200, 120, 40]);
            bgr.extend_from_slice(&[40, 120, 200]);
        }
        let pic_rgb = to_i420(Pixel::Rgb, &rgb, 5, 3).unwrap();
        let pic_bgr = to_i420(Pixel::Bgr, &bgr, 5, 3).unwrap();
        assert_eq!((pic_rgb.width, pic_rgb.height), (4, 2));
        assert_eq!(pic_rgb, pic_bgr);

        let mut out = [0u8; 6];
        pic_rgb.scale_into((2, 2), &mut out);
        assert!(out[..4].iter().all(|&y| y == pic_rgb.y[0]));
        assert_eq!(out[4], pic_rgb.u[0]);
        assert_eq!(out[5], pic_rgb.v[0]);
    }

    #[test]
    fn bilinear_downscale_handles_widths_beyond_stack_tap_buffer() {
        // Exercises the >2048 heap fallback in `with_bilinear_taps`.
        let (src_w, src_h) = (2052usize, 2usize);
        let (dst_w, dst_h) = (2050usize, 2usize);
        let mut nv12 = Vec::with_capacity(src_w * src_h * 3 / 2);
        let mut i420 = Vec::with_capacity(src_w * src_h * 3 / 2);
        for row in 0..src_h {
            let line: Vec<u8> = (0..src_w)
                .map(|col| ((col * 7 + row * 19) & 0xFF) as u8)
                .collect();
            nv12.extend_from_slice(&line);
            i420.extend_from_slice(&line);
        }
        let u_src: Vec<u8> = (0..src_w / 2)
            .map(|c| ((c * 5 + 30) & 0xFF) as u8)
            .collect();
        let v_src: Vec<u8> = (0..src_w / 2)
            .map(|c| ((c * 11 + 80) & 0xFF) as u8)
            .collect();
        for (&u, &v) in u_src.iter().zip(&v_src) {
            nv12.push(u);
            nv12.push(v);
        }
        i420.extend_from_slice(&u_src);
        i420.extend_from_slice(&v_src);

        let mut nv12_out = vec![0u8; dst_w * dst_h * 3 / 2];
        let mut i420_out = vec![0u8; dst_w * dst_h * 3 / 2];
        assert!(nv12_into(
            &nv12,
            src_w,
            src_h,
            src_w,
            (dst_w, dst_h),
            &mut nv12_out
        ));
        assert!(planar_into(
            &i420,
            src_w,
            src_h,
            src_w,
            (dst_w, dst_h),
            &mut i420_out
        ));
        assert_eq!(nv12_out, i420_out);
        assert_eq!(nv12_out[0], nv12[0]);
        assert_eq!(nv12_out[dst_w - 1], nv12[src_w - 1]);
    }
}
