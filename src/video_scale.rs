//! Enlarge decoded I420 pictures on the call's decoder thread. The UI still
//! fits the result into its window after RGB conversion and rotation.

type Size = (usize, usize);

fn target((w, h): Size, [width, height]: [u16; 2], turns: u8) -> Option<Size> {
    if w.min(h) < 240 || w.min(h) >= 720 || w.max(h) >= 1280 || (w | h) & 1 != 0 {
        return None;
    }
    let (vw, vh) = if turns.is_multiple_of(2) {
        (width, height)
    } else {
        (height, width)
    };
    let scale = 2.0_f64
        .min(f64::from(vw) / w as f64)
        .min(f64::from(vh) / h as f64)
        .min(1280.0 / w.max(h) as f64)
        .min(720.0 / w.min(h) as f64);
    let even = |n| (n as f64 * scale / 2.0).round() as usize * 2;
    let out = (
        even(w).min(usize::from(vw & !1)),
        even(h).min(usize::from(vh & !1)),
    );
    (out.0 > w && out.1 > h).then_some(out)
}

// Normalized four-tap Lanczos-2, centered on pixel centers. Clamp each pass
// to the two central samples so a step cannot acquire a new bright/dark halo.
struct Tap {
    index: [usize; 4],
    weight: [i32; 4],
}

impl Tap {
    fn axis(input: usize, output: usize) -> Vec<Self> {
        let sinc = |x: f64| if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
        (0..output)
            .map(|i| {
                let x = (i as f64 + 0.5) * input as f64 / output as f64 - 0.5;
                let points = [-1, 0, 1, 2].map(|offset| x.floor() as isize + offset);
                let raw = points.map(|p| {
                    let t = (x - p as f64) * std::f64::consts::PI;
                    sinc(t) * sinc(t * 0.5)
                });
                let norm = 16384.0 / raw.iter().sum::<f64>();
                let mut weight = raw.map(|v| (v * norm).round() as i32);
                weight[1] += 16384 - weight.iter().sum::<i32>();
                Self {
                    index: points.map(|p| p.clamp(0, input as isize - 1) as usize),
                    weight,
                }
            })
            .collect()
    }

    #[inline]
    fn filter(&self, a: u8, b: u8, c: u8, d: u8) -> u8 {
        let [p, q, r, s] = self.weight;
        let sum = p * a as i32 + q * b as i32 + r * c as i32 + s * d as i32;
        (((sum + 8192) >> 14).clamp(0, 255) as u8).clamp(b.min(c), b.max(c))
    }
}

struct Scale {
    input: Size,
    x: Vec<Tap>,
    y: Vec<Tap>,
    work: Vec<u8>,
}

impl Scale {
    fn new((w, h): Size, (ow, oh): Size) -> Self {
        Self {
            input: (w, h),
            x: Tap::axis(w, ow),
            y: Tap::axis(h, oh),
            work: vec![0; ow * h],
        }
    }

    fn apply(&mut self, src: &[u8], stride: usize, dst: &mut [u8]) -> Option<()> {
        let (width, height) = self.input;
        if stride < width || src.len() < stride.checked_mul(height - 1)?.checked_add(width)? {
            return None;
        }
        let ow = self.x.len();
        for (input, row) in src.chunks(stride).zip(self.work.chunks_exact_mut(ow)) {
            for (out, t) in row.iter_mut().zip(&self.x) {
                let [a, b, c, d] = t.index;
                *out = t.filter(input[a], input[b], input[c], input[d]);
            }
        }
        let line = |i: usize| &self.work[i * ow..(i + 1) * ow];
        for (t, row) in self.y.iter().zip(dst.chunks_exact_mut(ow)) {
            let [a, b, c, d] = t.index.map(line);
            for (i, out) in row.iter_mut().enumerate() {
                *out = t.filter(a[i], b[i], c[i], d[i]);
            }
        }
        Some(())
    }
}

struct Plan {
    size: Size,
    out: Size,
    luma: Scale,
    chroma: Scale,
    pixels: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Scaler(Option<Plan>);

pub(crate) struct Picture<'a> {
    pub planes: [&'a [u8]; 3],
    pub size: Size,
}

impl Scaler {
    pub(crate) fn enlarge(
        &mut self,
        planes: [&[u8]; 3],
        strides: (usize, usize, usize),
        size: Size,
        viewport: [u16; 2],
        turns: u8,
    ) -> Option<Picture<'_>> {
        let out = target(size, viewport, turns)?;
        let (w, h) = size;
        let (ow, oh) = out;
        // Reuse the weights and both passes' scratch space between pictures.
        if self
            .0
            .as_ref()
            .is_none_or(|p| p.size != size || p.out != out)
        {
            self.0 = Some(Plan {
                size,
                out,
                luma: Scale::new(size, out),
                chroma: Scale::new((w / 2, h / 2), (ow / 2, oh / 2)),
                pixels: vec![0; ow * oh * 3 / 2],
            });
        }
        let plan = self.0.as_mut()?;
        let (y, uv) = plan.pixels.split_at_mut(ow * oh);
        let (u, v) = uv.split_at_mut(ow * oh / 4);
        plan.luma.apply(planes[0], strides.0, y)?;
        plan.chroma.apply(planes[1], strides.1, u)?;
        plan.chroma.apply(planes[2], strides.2, v)?;
        Some(Picture {
            planes: [y, u, v],
            size: out,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_enlarge_into_available_pixels_after_rotation() {
        assert_eq!(target((640, 360), [1280, 720], 0), Some((1280, 720)));
        assert_eq!(target((640, 360), [720, 1280], 3), Some((1280, 720)));
        assert_eq!(target((480, 854), [1600, 2200], 0), Some((720, 1280)));
        assert_eq!(target((320, 240), [2000, 2000], 0), Some((640, 480)));
        assert_eq!(target((640, 360), [960, 540], 0), Some((960, 540)));
        assert_eq!(target((640, 360), [961, 541], 0), Some((960, 540)));
        for area in [[0, 0], [640, 360], [1920, 300], [640, 1000]] {
            assert_eq!(target((640, 360), area, 0), None);
        }
        for size in [(1280, 720), (1920, 1080), (160, 96), (641, 360), (0, 0)] {
            assert_eq!(target(size, [3000, 3000], 0), None);
        }
    }

    #[test]
    fn each_plane_uses_its_stride_and_never_exceeds_the_edge() {
        let mut scale = Scale::new((4, 2), (8, 4));
        let mut out = [0; 32];
        let pixels = [20, 20, 180, 180, 255, 255, 20, 20, 180, 180];
        scale.apply(&pixels, 6, &mut out).unwrap();
        for row in out.as_chunks::<8>().0 {
            assert_eq!(&row[..3], &[20; 3]);
            assert_eq!(&row[5..], &[180; 3]);
            assert!(row.windows(2).all(|p| p[0] <= p[1]));
        }
        assert!(scale.apply(&pixels[..9], 6, &mut out).is_none());
        assert!(scale.apply(&pixels, 3, &mut out).is_none());
    }
}
