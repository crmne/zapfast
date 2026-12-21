//! Pure-Rust color management (ICC and CICP) and linear-light resampling.
//!
//! Decoded images carrying wide-gamut ICC profiles (Display P3, Rec. 2020,
//! Adobe RGB, ProPhoto RGB) or PNG `cICP` tags (including PQ and HLG HDR) are
//! converted row-by-row into extended linear sRGB via `moxcms`, resampled in
//! linear light with premultiplied alpha using a bounded ring buffer,
//! tone-mapped with a smooth luminance highlight shoulder when peak headroom
//! exceeds SDR white, gamut-compressed into sRGB with constant-hue Oklab
//! soft-knee mapping, and encoded back to sRGB with 2D IGN dithering where
//! precision exceeds 8-bit SDR.

use std::sync::{Arc, LazyLock};

/// Upper bound on embedded ICC profile bytes accepted for parsing (4 MiB).
const MAX_ICC_BYTES: usize = 4 * 1024 * 1024;
/// Upper bound on ICC tag table entries accepted before calling `moxcms`.
const MAX_ICC_TAGS: usize = 256;
/// Upper bound on aggregate `mluc` localized-string records across an ICC profile.
const MAX_ICC_MLUC_RECORDS: usize = 256;
/// Upper bound on aggregate `mluc` UTF-16 byte length across an ICC profile (CWE-409 guard).
const MAX_ICC_MLUC_BYTES: usize = 256 * 1024;
/// Tight parser bounds against hostile ICC CLUT/TRC allocations.
const ICC_PARSING_OPTIONS: moxcms::ParsingOptions = moxcms::ParsingOptions {
    max_profile_size: MAX_ICC_BYTES,
    max_allowed_clut_size: 2 * 1024 * 1024,
    max_allowed_trc_size: 8_192,
};
/// ITU-R BT.2408 SDR diffuse white reference luminance in nits.
const SDR_WHITE_NITS: f32 = 203.0;
/// SMPTE ST 2084 (PQ) peak luminance in nits.
const PQ_PEAK_NITS: f32 = 10_000.0;
/// HLG reference display peak luminance in nits (BT.2100 / BT.2408).
const HLG_PEAK_NITS: f32 = 1_000.0;

static SRGB_U8_TO_LINEAR_LUT: LazyLock<[f32; 256]> =
    LazyLock::new(|| std::array::from_fn(|i| srgb_to_linear(i as f32 / 255.0)));

static LINEAR_TO_SRGB_F32_LUT: LazyLock<[f32; 4096]> =
    LazyLock::new(|| std::array::from_fn(|i| linear_to_srgb(i as f32 / 4095.0) * 255.0));

static LINEAR_TO_SRGB_U8_LUT: LazyLock<[u8; 4096]> = LazyLock::new(|| {
    let f32_lut = &*LINEAR_TO_SRGB_F32_LUT;
    std::array::from_fn(|i| f32_lut[i].round().clamp(0.0, 255.0) as u8)
});

// ============================================================================
// Color-space & perceptual gamut/tone math
// ============================================================================

/// Exact IEC 61966-2-1 sRGB EOTF (companded `[0, 1]` -> linear `[0, 1]`).
#[inline]
fn srgb_to_linear(c: f32) -> f32 {
    if !c.is_finite() {
        return 0.0;
    }
    let c = c.clamp(0.0, 1.0);
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Exact IEC 61966-2-1 sRGB OETF (linear `[0, 1]` -> companded `[0, 1]`).
#[inline]
fn linear_to_srgb(c: f32) -> f32 {
    if !c.is_finite() {
        return 0.0;
    }
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
#[inline]
fn srgb_u8_to_linear(v: u8) -> f32 {
    SRGB_U8_TO_LINEAR_LUT[usize::from(v)]
}

#[inline]
fn linear_to_srgb_u8_with_lut(v: f32, lut: &[u8; 4096]) -> u8 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    if v >= 1.0 {
        return 255;
    }
    let idx = ((v * 4095.0 + 0.5) as usize).min(4095);
    lut[idx]
}

#[cfg(test)]
#[inline]
fn linear_to_srgb_u8(v: f32) -> u8 {
    linear_to_srgb_u8_with_lut(v, &LINEAR_TO_SRGB_U8_LUT)
}

/// Linearly interpolated 4096-entry LUT linear `f32` -> sRGB `u8` with 2D
/// Jimenez (2014) Interleaved Gradient Noise sub-LSB dithering.
#[inline]
fn linear_to_srgb_u8_dithered_with_lut(v: f32, x: usize, y: usize, lut: &[f32; 4096]) -> u8 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    if v >= 1.0 {
        return 255;
    }
    let scaled = v * 4095.0;
    let i0 = (scaled as usize).min(4094);
    let frac = scaled - i0 as f32;
    let srgb_255 = lut[i0] + (lut[i0 + 1] - lut[i0]) * frac;
    let xf = (x & 0x3fff) as f32;
    let yf = (y & 0x3fff) as f32;
    let ign = (52.982_918 * (0.067_110_56 * xf + 0.005_837_15 * yf).fract()).fract();
    (srgb_255 + ign - 0.5).round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
#[inline]
fn linear_to_srgb_u8_dithered(v: f32, x: usize, y: usize) -> u8 {
    linear_to_srgb_u8_dithered_with_lut(v, x, y, &LINEAR_TO_SRGB_F32_LUT)
}

#[inline]
fn all_finite(rgb: [f32; 3]) -> bool {
    rgb[0].is_finite() && rgb[1].is_finite() && rgb[2].is_finite()
}

/// Rec. 709 / sRGB linear luminance. Returns `0.0` for non-finite inputs.
#[inline]
fn luma709(rgb: [f32; 3]) -> f32 {
    if !all_finite(rgb) {
        return 0.0;
    }
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

/// Signed extended-linear sRGB -> Oklab `(L, a, b)`.
#[inline]
fn srgb_to_oklab(rgb: [f32; 3]) -> [f32; 3] {
    if !all_finite(rgb) {
        return [0.0; 3];
    }
    let l = (0.412_221_47 * rgb[0] + 0.536_332_54 * rgb[1] + 0.051_445_99 * rgb[2]).cbrt();
    let m = (0.211_903_5 * rgb[0] + 0.680_699_5 * rgb[1] + 0.107_396_96 * rgb[2]).cbrt();
    let s = (0.088_302_46 * rgb[0] + 0.281_718_84 * rgb[1] + 0.629_978_7 * rgb[2]).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_05 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_04 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// Oklab `(L, a, b)` -> extended-linear sRGB (inverse of [`srgb_to_oklab`]).
#[inline]
fn oklab_to_srgb(lab: [f32; 3]) -> [f32; 3] {
    if !all_finite(lab) {
        return [0.0; 3];
    }
    let l_ = lab[0] + 0.396_337_78 * lab[1] + 0.215_803_76 * lab[2];
    let m_ = lab[0] - 0.105_561_35 * lab[1] - 0.063_854_17 * lab[2];
    let s_ = lab[0] - 0.089_484_18 * lab[1] - 1.291_485_5 * lab[2];
    let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_93 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
        -0.004_196_09 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

#[inline]
fn in_srgb_gamut(rgb: [f32; 3]) -> bool {
    rgb.iter().all(|&c| (-1e-5..=1.0 + 1e-5).contains(&c))
}

/// Cusp-aware, constant-hue soft-knee Oklab gamut compression into linear sRGB
/// `[0, 1]^3`. Interior colors within 90% of the gamut boundary pass through
/// untouched.
fn gamut_map_oklab(rgb: [f32; 3]) -> [f32; 3] {
    if !all_finite(rgb) {
        return [0.0; 3];
    }
    let [mut l, a, b] = srgb_to_oklab(rgb);
    if l <= 0.0 {
        return [0.0; 3];
    }
    let c = (a * a + b * b).sqrt();
    if c <= 1e-6 {
        let g = (l * l * l).clamp(0.0, 1.0);
        return [g, g, g];
    }

    let knee_frac = 0.90_f32;
    if in_srgb_gamut(rgb) && in_srgb_gamut(oklab_to_srgb([l, a / knee_frac, b / knee_frac])) {
        return rgb;
    }

    let peak = rgb[0].max(rgb[1]).max(rgb[2]);
    if peak > 1.0 && l > 0.8 {
        let start = (l / peak.cbrt()).clamp(0.8, 1.0);
        let span = 0.5 * (1.0 - start);
        let excess = l - start;
        l = start + span * (excess / (span + excess).max(1e-6));
    }

    let (ca, cb) = (a / c, b / c);
    // The entire sRGB gamut fits inside Oklab chroma < 0.33 for every lightness.
    let (mut lo, mut hi) = (0.0_f32, 0.40_f32);
    for _ in 0..10 {
        let mid = 0.5 * (lo + hi);
        if in_srgb_gamut(oklab_to_srgb([l, mid * ca, mid * cb])) {
            lo = mid;
        } else {
            hi = mid;
        }
    }

    let knee = knee_frac * lo;
    let c_out = if c <= knee {
        c
    } else {
        let margin = (lo - knee).max(1e-5);
        let over = c - knee;
        knee + margin * (over / (over + margin))
    };

    let mapped = oklab_to_srgb([l, c_out * ca, c_out * cb]);
    [
        mapped[0].clamp(0.0, 1.0),
        mapped[1].clamp(0.0, 1.0),
        mapped[2].clamp(0.0, 1.0),
    ]
}

/// Maps extended-linear sRGB (including HDR values `> 1.0`) into SDR linear
/// sRGB `[0, 1]^3` with a smooth Rec. 709 luminance highlight shoulder when
/// `peak > 1.001`, followed by [`gamut_map_oklab`].
fn sdr_output_map(rgb: [f32; 3], peak: f32) -> [f32; 3] {
    if !all_finite(rgb) {
        return [0.0; 3];
    }
    let peak = if peak.is_finite() { peak } else { 1.0 };
    let mut out = rgb;
    if peak > 1.001 {
        let y = luma709(out);
        if y > 1e-6 {
            let t_peak = ((peak - 1.0) / 3.0).clamp(0.0, 1.0);
            let knee = 0.98 - 0.26 * t_peak;
            if y > knee {
                let span = (1.0 - knee).max(1e-4);
                let over = y - knee;
                let s = (knee + span * (over / (over + span))) / y;
                out = [out[0] * s, out[1] * s, out[2] * s];
            }
        }
    }
    gamut_map_oklab(out)
}

// ============================================================================
// PNG cICP & ICC source plan resolution
// ============================================================================

/// Extracts a valid PNG `cICP` color-space chunk ahead of `IDAT`/`IEND` per
/// PNG Third Edition §11.3.3.6 (length 4, `matrix_coefficients == Identity`,
/// `full_range == 1`, non-XYZ concrete primaries and transfer).
pub(crate) fn extract_png_cicp(bytes: &[u8]) -> Option<moxcms::CicpProfile> {
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 8 || bytes[..8] != PNG_SIG {
        return None;
    }
    let mut pos = 8;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let next = data_start.checked_add(len)?.checked_add(4)?;
        if next > bytes.len() {
            break;
        }
        if kind == b"cICP" {
            if len != 4 {
                return None;
            }
            let color_primaries = moxcms::CicpColorPrimaries::try_from(bytes[data_start]).ok()?;
            let transfer_characteristics =
                moxcms::TransferCharacteristics::try_from(bytes[data_start + 1]).ok()?;
            let matrix_coefficients =
                moxcms::MatrixCoefficients::try_from(bytes[data_start + 2]).ok()?;
            let full_range = bytes[data_start + 3];
            if matrix_coefficients != moxcms::MatrixCoefficients::Identity
                || full_range != 1
                || matches!(
                    color_primaries,
                    moxcms::CicpColorPrimaries::Reserved
                        | moxcms::CicpColorPrimaries::Unspecified
                        | moxcms::CicpColorPrimaries::Xyz
                )
                || matches!(
                    transfer_characteristics,
                    moxcms::TransferCharacteristics::Reserved
                        | moxcms::TransferCharacteristics::Unspecified
                )
            {
                return None;
            }
            return Some(moxcms::CicpProfile {
                color_primaries,
                transfer_characteristics,
                matrix_coefficients,
                full_range: true,
            });
        }
        if kind == b"IDAT" || kind == b"IEND" {
            break;
        }
        pos = next;
    }
    None
}

/// PQ (SMPTE ST 2084) EOTF -> linear intensity in SDR diffuse-white units.
#[inline]
fn pq_to_linear_sdr_units(v: f32) -> f32 {
    const M1: f32 = 2610.0 / 16384.0;
    const M2: f32 = (2523.0 / 4096.0) * 128.0;
    const C1: f32 = 3424.0 / 4096.0;
    const C2: f32 = (2413.0 / 4096.0) * 32.0;
    const C3: f32 = (2392.0 / 4096.0) * 32.0;

    if !v.is_finite() || v <= 0.0 {
        return 0.0;
    }
    let vp = v.clamp(0.0, 1.0).powf(1.0 / M2);
    let y_norm = ((vp - C1).max(0.0) / (C2 - C3 * vp).max(1e-12)).powf(1.0 / M1);
    y_norm * (PQ_PEAK_NITS / SDR_WHITE_NITS)
}

/// HLG (ARIB STD-B67 / BT.2100) inverse OETF.
#[inline]
fn hlg_inv_oetf(e: f32) -> f32 {
    const A: f32 = 0.178_832_77;
    const B: f32 = 1.0 - 4.0 * A;
    const C: f32 = 0.559_910_7;

    if !e.is_finite() || e <= 0.0 {
        return 0.0;
    }
    let e = e.clamp(0.0, 1.0);
    if e <= 0.5 {
        e * e / 3.0
    } else {
        (((e - C) / A).exp() + B) / 12.0
    }
}

/// HLG OOTF (1000-nit reference display, gamma = 1.2) in SDR white units.
#[inline]
fn hlg_scene_to_display_sdr_units(rgb: [f32; 3], luma_weights: [f32; 3]) -> [f32; 3] {
    let ys =
        (luma_weights[0] * rgb[0] + luma_weights[1] * rgb[1] + luma_weights[2] * rgb[2]).max(0.0);
    if ys <= 1e-12 {
        return [0.0; 3];
    }
    let gain = ys.powf(0.2) * (HLG_PEAK_NITS / SDR_WHITE_NITS);
    [rgb[0] * gain, rgb[1] * gain, rgb[2] * gain]
}

#[inline]
fn mul3x3(m: [[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn det3x3(m: [[f32; 3]; 3]) -> f32 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

fn is_identity_matrix(m: [[f32; 3]; 3]) -> bool {
    for (r, row) in m.iter().enumerate() {
        for (c, &v) in row.iter().enumerate() {
            let expected = if r == c { 1.0 } else { 0.0 };
            if !v.is_finite() || (v - expected).abs() >= 1e-3 {
                return false;
            }
        }
    }
    true
}

fn max_matrix_luma(m: [[f32; 3]; 3]) -> f32 {
    let col = |j: usize| (0.2126 * m[0][j] + 0.7152 * m[1][j] + 0.0722 * m[2][j]).max(0.0);
    col(0) + col(1) + col(2)
}

fn luma_weights_for_primaries(p: moxcms::CicpColorPrimaries) -> [f32; 3] {
    match p {
        moxcms::CicpColorPrimaries::Bt2020 => [0.2627, 0.6780, 0.0593],
        moxcms::CicpColorPrimaries::Smpte431 | moxcms::CicpColorPrimaries::Smpte432 => {
            [0.228_974_56, 0.691_738_52, 0.079_286_91]
        }
        _ => [0.2126, 0.7152, 0.0722],
    }
}

fn is_plain_srgb_cicp(cicp: moxcms::CicpProfile) -> bool {
    cicp.color_primaries == moxcms::CicpColorPrimaries::Bt709
        && cicp.transfer_characteristics == moxcms::TransferCharacteristics::Srgb
}

fn is_srgb_profile(profile: &moxcms::ColorProfile) -> bool {
    if profile.color_space != moxcms::DataColorSpace::Rgb
        || profile.pcs != moxcms::DataColorSpace::Xyz
        || profile.lut_a_to_b_perceptual.is_some()
        || profile.lut_a_to_b_colorimetric.is_some()
        || profile.lut_a_to_b_saturation.is_some()
    {
        return false;
    }
    if let Some(cicp) = profile.cicp {
        if is_plain_srgb_cicp(cicp) {
            return true;
        }
        if !matches!(
            cicp.color_primaries,
            moxcms::CicpColorPrimaries::Unspecified | moxcms::CicpColorPrimaries::Reserved
        ) && !matches!(
            cicp.transfer_characteristics,
            moxcms::TransferCharacteristics::Unspecified
                | moxcms::TransferCharacteristics::Reserved
        ) {
            return false;
        }
    }
    if !profile.is_matrix_shaper() {
        return false;
    }

    let m = profile.transform_matrix(&moxcms::ColorProfile::new_srgb());
    for (r, row) in m.v.iter().enumerate() {
        for (c, &v) in row.iter().enumerate() {
            let expected = if r == c { 1.0 } else { 0.0 };
            if !v.is_finite() || (v - expected).abs() >= 1e-3 {
                return false;
            }
        }
    }
    for trc in [&profile.red_trc, &profile.green_trc, &profile.blue_trc] {
        let Some(eval) = trc.as_ref().and_then(|t| t.make_linear_evaluator().ok()) else {
            return false;
        };
        if [0.05_f32, 0.2, 0.5, 0.8].iter().any(|&x| {
            let diff = (eval.evaluate_value(x) - srgb_to_linear(x)).abs();
            !diff.is_finite() || diff > 2e-3
        }) {
            return false;
        }
    }
    true
}

enum LinearSourcePlan {
    Srgb,
    PqMatrix {
        matrix: [[f32; 3]; 3],
    },
    HlgMatrix {
        matrix: [[f32; 3]; 3],
        luma_weights: [f32; 3],
    },
    MatrixShaper {
        r_eval: Box<dyn moxcms::ToneCurveEvaluator + Send + Sync>,
        g_eval: Box<dyn moxcms::ToneCurveEvaluator + Send + Sync>,
        b_eval: Box<dyn moxcms::ToneCurveEvaluator + Send + Sync>,
        matrix: [[f32; 3]; 3],
        wide_gamut: bool,
    },
    GeneralProfile(Arc<moxcms::TransformF32Executor>),
}

fn plan_from_profile(
    profile: moxcms::ColorProfile,
    prefer_cicp_trc: bool,
) -> Option<LinearSourcePlan> {
    if profile.color_space != moxcms::DataColorSpace::Rgb {
        return None;
    }
    if profile
        .cicp
        .is_some_and(|c| c.color_primaries == moxcms::CicpColorPrimaries::Xyz)
    {
        return None;
    }
    if is_srgb_profile(&profile) {
        return Some(LinearSourcePlan::Srgb);
    }

    let has_lut = profile.lut_a_to_b_perceptual.is_some()
        || profile.lut_a_to_b_colorimetric.is_some()
        || profile.lut_a_to_b_saturation.is_some();

    if profile.is_matrix_shaper() && !has_lut && profile.pcs == moxcms::DataColorSpace::Xyz {
        let m = profile.transform_matrix(&moxcms::ColorProfile::new_srgb());
        let matrix = [
            [m.v[0][0] as f32, m.v[0][1] as f32, m.v[0][2] as f32],
            [m.v[1][0] as f32, m.v[1][1] as f32, m.v[1][2] as f32],
            [m.v[2][0] as f32, m.v[2][1] as f32, m.v[2][2] as f32],
        ];
        let det = det3x3(matrix);
        if !matrix.iter().flatten().all(|v| v.is_finite()) || !det.is_finite() || det.abs() <= 1e-6
        {
            return None;
        }
        let wide_gamut = !is_identity_matrix(matrix);
        if let Some(cicp) = profile.cicp {
            match cicp.transfer_characteristics {
                moxcms::TransferCharacteristics::Smpte2084 => {
                    return Some(LinearSourcePlan::PqMatrix { matrix });
                }
                moxcms::TransferCharacteristics::Hlg => {
                    return Some(LinearSourcePlan::HlgMatrix {
                        matrix,
                        luma_weights: luma_weights_for_primaries(cicp.color_primaries),
                    });
                }
                tc if prefer_cicp_trc => {
                    if let (Ok(r_eval), Ok(g_eval), Ok(b_eval)) = (
                        moxcms::ToneReprCurve::make_cicp_linear_evaluator(tc),
                        moxcms::ToneReprCurve::make_cicp_linear_evaluator(tc),
                        moxcms::ToneReprCurve::make_cicp_linear_evaluator(tc),
                    ) {
                        return Some(LinearSourcePlan::MatrixShaper {
                            r_eval,
                            g_eval,
                            b_eval,
                            matrix,
                            wide_gamut,
                        });
                    }
                }
                _ => {}
            }
        }
        return Some(LinearSourcePlan::MatrixShaper {
            r_eval: profile.red_trc.as_ref()?.make_linear_evaluator().ok()?,
            g_eval: profile.green_trc.as_ref()?.make_linear_evaluator().ok()?,
            b_eval: profile.blue_trc.as_ref()?.make_linear_evaluator().ok()?,
            matrix,
            wide_gamut,
        });
    }

    let srgb = moxcms::ColorProfile::new_srgb();
    match profile.create_transform_f32(
        moxcms::Layout::Rgba,
        &srgb,
        moxcms::Layout::Rgba,
        moxcms::TransformOptions::default(),
    ) {
        Ok(executor) => Some(LinearSourcePlan::GeneralProfile(executor)),
        Err(err) => {
            log::debug!("ignoring unsupported ICC color profile: {err}");
            None
        }
    }
}

/// Pre-validates an ICC profile's tag table and `mluc` (multiLocalizedUnicode)
/// tags before calling `moxcms::ColorProfile::new_from_slice_with_options`.
///
/// `moxcms` decodes each `mluc` record independently without an aggregate text
/// limit, so a tiny profile with many records pointing at the same UTF-16
/// slice (or several tags aliasing the same `mluc` payload) can expand
/// quadratically into hundreds of MiB (CWE-409). Rejecting out-of-bounds tag
/// counts, `mluc` record counts, and aggregate `mluc` byte lengths here keeps
/// ICC parsing strictly bounded.
fn icc_within_mluc_bounds(bytes: &[u8]) -> bool {
    const HEADER_LEN: usize = 128;
    const TAG_TABLE_START: usize = HEADER_LEN + 4;
    const TAG_ENTRY_LEN: usize = 12;

    if bytes.len() < TAG_TABLE_START || bytes.len() > MAX_ICC_BYTES {
        return false;
    }
    let tag_count = u32::from_be_bytes([bytes[128], bytes[129], bytes[130], bytes[131]]) as usize;
    if tag_count > MAX_ICC_TAGS {
        return false;
    }
    let Some(table_end) = tag_count
        .checked_mul(TAG_ENTRY_LEN)
        .and_then(|n| TAG_TABLE_START.checked_add(n))
    else {
        return false;
    };
    if table_end > bytes.len() {
        return false;
    }

    let mut total_mluc_records = 0usize;
    let mut total_mluc_bytes = 0usize;

    for entry in bytes[TAG_TABLE_START..table_end]
        .as_chunks::<TAG_ENTRY_LEN>()
        .0
    {
        let tag_offset = u32::from_be_bytes([entry[4], entry[5], entry[6], entry[7]]) as usize;
        let tag_size = u32::from_be_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        if tag_size < 4 {
            continue;
        }
        let Some(tag_end) = tag_offset.checked_add(tag_size) else {
            return false;
        };
        let Some(tag) = bytes.get(tag_offset..tag_end) else {
            return false;
        };
        if &tag[0..4] != b"mluc" {
            continue;
        }
        if tag.len() < 16 {
            return false;
        }
        let record_count = u32::from_be_bytes([tag[8], tag[9], tag[10], tag[11]]) as usize;
        // `moxcms` unconditionally inspects record 0 at bytes 16..28 when the
        // `mluc` payload is at least 28 bytes long, even if `record_count == 0`.
        let inspected_records = if record_count == 0 && tag.len() >= 28 {
            1
        } else {
            record_count
        };
        total_mluc_records = total_mluc_records.saturating_add(inspected_records);
        if total_mluc_records > MAX_ICC_MLUC_RECORDS {
            return false;
        }
        for i in 0..inspected_records {
            let Some(rec_start) = i.checked_mul(12).and_then(|o| 16usize.checked_add(o)) else {
                return false;
            };
            let Some(rec_end) = rec_start.checked_add(12) else {
                return false;
            };
            let Some(rec) = tag.get(rec_start..rec_end) else {
                return false;
            };
            let rec_len = u32::from_be_bytes([rec[4], rec[5], rec[6], rec[7]]) as usize;
            total_mluc_bytes = total_mluc_bytes.saturating_add(rec_len);
            if total_mluc_bytes > MAX_ICC_MLUC_BYTES {
                return false;
            }
        }
    }

    true
}

fn resolve_source_plan(icc: Option<&[u8]>, cicp: Option<moxcms::CicpProfile>) -> LinearSourcePlan {
    if let Some(mox_cicp) = cicp {
        if is_plain_srgb_cicp(mox_cicp) {
            return LinearSourcePlan::Srgb;
        }
        let profile = moxcms::ColorProfile::new_from_cicp(mox_cicp);
        if profile.is_matrix_shaper()
            && let Some(plan) = plan_from_profile(profile, true)
        {
            return plan;
        }
    }
    if let Some(bytes) = icc
        && !bytes.is_empty()
    {
        if !icc_within_mluc_bounds(bytes) {
            log::debug!("ignoring ICC color profile exceeding tag/mluc expansion bounds");
        } else {
            match moxcms::ColorProfile::new_from_slice_with_options(bytes, ICC_PARSING_OPTIONS) {
                Ok(profile) => {
                    if let Some(plan) = plan_from_profile(profile, false) {
                        return plan;
                    }
                }
                Err(err) => {
                    log::debug!("ignoring malformed ICC color profile: {err}");
                }
            }
        }
    }
    LinearSourcePlan::Srgb
}

// ============================================================================
// Unified row-streaming color transform + linear-light resampling
// ============================================================================

struct RowLinearizer {
    plan: LinearSourcePlan,
    u8_luts: Option<[[f32; 256]; 3]>,
    clut_src: Vec<f32>,
    clut_dst: Vec<f32>,
    untagged_linear_float: bool,
}

impl RowLinearizer {
    fn new(plan: LinearSourcePlan, for_u8: bool, untagged_linear_float: bool) -> Self {
        let u8_luts = if for_u8 {
            match &plan {
                LinearSourcePlan::PqMatrix { .. } => {
                    let lut = std::array::from_fn(|i| pq_to_linear_sdr_units(i as f32 / 255.0));
                    Some([lut, lut, lut])
                }
                LinearSourcePlan::HlgMatrix { .. } => {
                    let lut = std::array::from_fn(|i| hlg_inv_oetf(i as f32 / 255.0));
                    Some([lut, lut, lut])
                }
                LinearSourcePlan::MatrixShaper {
                    r_eval,
                    g_eval,
                    b_eval,
                    ..
                } => Some([
                    std::array::from_fn(|i| r_eval.evaluate_value(i as f32 / 255.0)),
                    std::array::from_fn(|i| g_eval.evaluate_value(i as f32 / 255.0)),
                    std::array::from_fn(|i| b_eval.evaluate_value(i as f32 / 255.0)),
                ]),
                LinearSourcePlan::Srgb | LinearSourcePlan::GeneralProfile(_) => None,
            }
        } else {
            None
        };
        Self {
            plan,
            u8_luts,
            clut_src: Vec::new(),
            clut_dst: Vec::new(),
            untagged_linear_float,
        }
    }

    fn needs_hdr_peak_scan(&self) -> bool {
        match &self.plan {
            LinearSourcePlan::PqMatrix { .. } | LinearSourcePlan::HlgMatrix { .. } => true,
            LinearSourcePlan::Srgb => self.untagged_linear_float,
            LinearSourcePlan::MatrixShaper {
                r_eval,
                g_eval,
                b_eval,
                matrix,
                ..
            } => {
                max_matrix_luma(*matrix) > 1.01
                    || r_eval.evaluate_value(1.0) > 1.01
                    || g_eval.evaluate_value(1.0) > 1.01
                    || b_eval.evaluate_value(1.0) > 1.01
            }
            LinearSourcePlan::GeneralProfile(_) => false,
        }
    }

    fn is_wide_gamut(&self) -> bool {
        match &self.plan {
            LinearSourcePlan::PqMatrix { .. } | LinearSourcePlan::HlgMatrix { .. } => true,
            LinearSourcePlan::MatrixShaper { wide_gamut, .. } => *wide_gamut,
            LinearSourcePlan::Srgb | LinearSourcePlan::GeneralProfile(_) => false,
        }
    }

    fn apply_clut_row(&mut self, dst: &mut [[f32; 4]]) {
        let LinearSourcePlan::GeneralProfile(executor) = &self.plan else {
            return;
        };
        let n = dst.len() * 4;
        self.clut_src.clear();
        self.clut_src.reserve(n);
        for px in dst.iter() {
            self.clut_src.extend_from_slice(px);
        }
        self.clut_dst.resize(n, 0.0);
        if let Err(err) = executor.transform(&self.clut_src, &mut self.clut_dst) {
            log::debug!("ICC CLUT row transform failed, falling back to sRGB: {err}");
            for px in dst.iter_mut() {
                if !self.untagged_linear_float {
                    px[0] = srgb_to_linear(px[0]);
                    px[1] = srgb_to_linear(px[1]);
                    px[2] = srgb_to_linear(px[2]);
                }
            }
            return;
        }
        for (px, out) in dst.iter_mut().zip(self.clut_dst.as_chunks::<4>().0) {
            px[0] = srgb_to_linear(out[0]);
            px[1] = srgb_to_linear(out[1]);
            px[2] = srgb_to_linear(out[2]);
            px[3] = if out[3].is_finite() {
                out[3].clamp(0.0, 1.0)
            } else {
                1.0
            };
        }
    }

    fn linearize_u8_row(&mut self, row_bytes: &[u8], channels: usize, dst: &mut [[f32; 4]]) {
        const INV_255: f32 = 1.0 / 255.0;
        match &self.plan {
            LinearSourcePlan::Srgb => {
                let lut = &*SRGB_U8_TO_LINEAR_LUT;
                match channels {
                    3 => {
                        for (out, px) in dst.iter_mut().zip(row_bytes.as_chunks::<3>().0) {
                            *out = [
                                lut[usize::from(px[0])],
                                lut[usize::from(px[1])],
                                lut[usize::from(px[2])],
                                1.0,
                            ];
                        }
                    }
                    4 => {
                        for (out, px) in dst.iter_mut().zip(row_bytes.as_chunks::<4>().0) {
                            *out = [
                                lut[usize::from(px[0])],
                                lut[usize::from(px[1])],
                                lut[usize::from(px[2])],
                                f32::from(px[3]) * INV_255,
                            ];
                        }
                    }
                    _ => {
                        for (out, px) in dst.iter_mut().zip(row_bytes.chunks_exact(channels)) {
                            let (r, g, b, a) = unpack_u8(px);
                            *out = [
                                lut[usize::from(r)],
                                lut[usize::from(g)],
                                lut[usize::from(b)],
                                f32::from(a) * INV_255,
                            ];
                        }
                    }
                }
            }
            LinearSourcePlan::PqMatrix { matrix }
            | LinearSourcePlan::MatrixShaper { matrix, .. } => {
                let luts = self.u8_luts.as_ref().expect("u8 LUTs built for 8-bit plan");
                for (out, px) in dst.iter_mut().zip(row_bytes.chunks_exact(channels)) {
                    let (r, g, b, a) = unpack_u8(px);
                    let lin = mul3x3(
                        *matrix,
                        [
                            luts[0][usize::from(r)],
                            luts[1][usize::from(g)],
                            luts[2][usize::from(b)],
                        ],
                    );
                    *out = [lin[0], lin[1], lin[2], f32::from(a) * INV_255];
                }
            }
            LinearSourcePlan::HlgMatrix {
                matrix,
                luma_weights,
            } => {
                let luts = self.u8_luts.as_ref().expect("u8 LUTs built for 8-bit plan");
                for (out, px) in dst.iter_mut().zip(row_bytes.chunks_exact(channels)) {
                    let (r, g, b, a) = unpack_u8(px);
                    let scene = [
                        luts[0][usize::from(r)],
                        luts[1][usize::from(g)],
                        luts[2][usize::from(b)],
                    ];
                    let lin = mul3x3(
                        *matrix,
                        hlg_scene_to_display_sdr_units(scene, *luma_weights),
                    );
                    *out = [lin[0], lin[1], lin[2], f32::from(a) * INV_255];
                }
            }
            LinearSourcePlan::GeneralProfile(_) => {
                for (out, px) in dst.iter_mut().zip(row_bytes.chunks_exact(channels)) {
                    let (r, g, b, a) = unpack_u8(px);
                    *out = [
                        f32::from(r) * INV_255,
                        f32::from(g) * INV_255,
                        f32::from(b) * INV_255,
                        f32::from(a) * INV_255,
                    ];
                }
                self.apply_clut_row(dst);
            }
        }
    }

    fn linearize_f32_row(&mut self, dst: &mut [[f32; 4]]) {
        match &self.plan {
            LinearSourcePlan::Srgb => {
                for px in dst.iter_mut() {
                    px[3] = if px[3].is_finite() {
                        px[3].clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    if self.untagged_linear_float {
                        px[0] = if px[0].is_finite() { px[0] } else { 0.0 };
                        px[1] = if px[1].is_finite() { px[1] } else { 0.0 };
                        px[2] = if px[2].is_finite() { px[2] } else { 0.0 };
                    } else {
                        px[0] = srgb_to_linear(px[0]);
                        px[1] = srgb_to_linear(px[1]);
                        px[2] = srgb_to_linear(px[2]);
                    }
                }
            }
            LinearSourcePlan::PqMatrix { matrix } => {
                for px in dst.iter_mut() {
                    let lin = mul3x3(
                        *matrix,
                        [
                            pq_to_linear_sdr_units(px[0]),
                            pq_to_linear_sdr_units(px[1]),
                            pq_to_linear_sdr_units(px[2]),
                        ],
                    );
                    px[0..3].copy_from_slice(&lin);
                    px[3] = if px[3].is_finite() {
                        px[3].clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                }
            }
            LinearSourcePlan::HlgMatrix {
                matrix,
                luma_weights,
            } => {
                for px in dst.iter_mut() {
                    let scene = [
                        hlg_inv_oetf(px[0]),
                        hlg_inv_oetf(px[1]),
                        hlg_inv_oetf(px[2]),
                    ];
                    let lin = mul3x3(
                        *matrix,
                        hlg_scene_to_display_sdr_units(scene, *luma_weights),
                    );
                    px[0..3].copy_from_slice(&lin);
                    px[3] = if px[3].is_finite() {
                        px[3].clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                }
            }
            LinearSourcePlan::MatrixShaper {
                r_eval,
                g_eval,
                b_eval,
                matrix,
                ..
            } => {
                for px in dst.iter_mut() {
                    let lin = mul3x3(
                        *matrix,
                        [
                            r_eval.evaluate_value(px[0]),
                            g_eval.evaluate_value(px[1]),
                            b_eval.evaluate_value(px[2]),
                        ],
                    );
                    px[0..3].copy_from_slice(&lin);
                    px[3] = if px[3].is_finite() {
                        px[3].clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                }
            }
            LinearSourcePlan::GeneralProfile(_) => self.apply_clut_row(dst),
        }
    }
}

#[inline]
fn sinc(x: f32) -> f32 {
    let ax = x.abs();
    if ax < 1e-6 {
        1.0
    } else {
        let px = std::f32::consts::PI * ax;
        px.sin() / px
    }
}

#[inline]
fn lanczos3(x: f32) -> f32 {
    let ax = x.abs();
    if ax >= 3.0 {
        0.0
    } else {
        sinc(ax) * sinc(ax / 3.0)
    }
}

struct FilterPlan {
    spans: Vec<(usize, usize, usize)>,
    weights: Vec<f32>,
}

impl FilterPlan {
    fn new(src_len: usize, dst_len: usize) -> Self {
        let ratio = src_len as f32 / dst_len as f32;
        let mut spans = Vec::with_capacity(dst_len);
        let mut weights = Vec::new();

        for dst in 0..dst_len {
            let (start, end, fallback) = if ratio > 3.0 {
                let x0 = dst as f32 * ratio;
                let x1 = (dst + 1) as f32 * ratio;
                let start = (x0.floor() as isize).clamp(0, src_len as isize - 1) as usize;
                let end = (x1.ceil() as isize).clamp(start as isize + 1, src_len as isize) as usize;
                (start, end, start)
            } else {
                let scale = ratio.max(1.0);
                let center = (dst as f32 + 0.5) * ratio - 0.5;
                let start = (center - 3.0 * scale).floor().max(0.0) as usize;
                let end = (((center + 3.0 * scale).ceil().max(0.0) as usize) + 1)
                    .min(src_len)
                    .max((start + 1).min(src_len));
                let nearest = (center.round() as isize).clamp(0, src_len as isize - 1) as usize;
                (start, end, nearest)
            };

            let w_off = weights.len();
            let mut sum = 0.0_f32;
            if ratio > 3.0 {
                let (x0, x1) = (dst as f32 * ratio, (dst + 1) as f32 * ratio);
                for sx in start..end {
                    let w = (x1.min((sx + 1) as f32) - x0.max(sx as f32)).max(0.0);
                    weights.push(w);
                    sum += w;
                }
            } else {
                let scale = ratio.max(1.0);
                let center = (dst as f32 + 0.5) * ratio - 0.5;
                for sx in start..end {
                    let w = lanczos3((sx as f32 - center) / scale);
                    weights.push(w);
                    sum += w;
                }
            }

            let count = end - start;
            if sum.abs() > 1e-8 {
                let inv = 1.0 / sum;
                for w in &mut weights[w_off..w_off + count] {
                    *w *= inv;
                }
                spans.push((start, w_off, count));
            } else {
                weights.truncate(w_off);
                weights.push(1.0);
                spans.push((fallback, w_off, 1));
            }
        }

        Self { spans, weights }
    }

    fn max_taps(&self) -> usize {
        self.spans
            .iter()
            .map(|&(_, _, count)| count)
            .max()
            .unwrap_or(1)
            .max(1)
    }
}

/// Streams premultiplied linear rows through a bounded ring buffer (`cap = 1`
/// for `>3x` continuous area downscales, `cap <= 20` for `<=3x` Lanczos3) and
/// delivers each finished output row to `write_row`.
fn stream_resample_premultiplied(
    src_w: usize,
    src_h: usize,
    out_w: usize,
    out_h: usize,
    mut read_premul_row: impl FnMut(usize, &mut [[f32; 4]]),
    mut write_row: impl FnMut(usize, &[[f32; 4]]),
) {
    let h_plan = FilterPlan::new(src_w, out_w);
    let v_plan = FilterPlan::new(src_h, out_h);
    let cap = if (src_h as f32 / out_h as f32) > 3.0 {
        1
    } else {
        v_plan.max_taps()
    };

    let mut src_row = vec![[0.0_f32; 4]; src_w];
    let mut ring = vec![[0.0_f32; 4]; cap * out_w];
    let mut ring_y: Vec<Option<usize>> = vec![None; cap];
    let mut acc_row = vec![[0.0_f32; 4]; out_w];

    for (out_y, &(start, w_off, count)) in v_plan.spans.iter().enumerate() {
        acc_row.fill([0.0_f32; 4]);
        for (dy, &vw) in v_plan.weights[w_off..w_off + count].iter().enumerate() {
            let src_y = start + dy;
            let slot = src_y % cap;
            let h_row = &mut ring[slot * out_w..(slot + 1) * out_w];
            if ring_y[slot] != Some(src_y) {
                read_premul_row(src_y, &mut src_row);
                for (out_px, &(hx, hw_off, hcount)) in h_row.iter_mut().zip(&h_plan.spans) {
                    let srcs = &src_row[hx..hx + hcount];
                    let weights = &h_plan.weights[hw_off..hw_off + hcount];
                    let (mut r, mut g, mut b, mut a) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
                    for i in 0..hcount {
                        let px = srcs[i];
                        let hw = weights[i];
                        r += px[0] * hw;
                        g += px[1] * hw;
                        b += px[2] * hw;
                        a += px[3] * hw;
                    }
                    *out_px = [r, g, b, a];
                }
                ring_y[slot] = Some(src_y);
            }
            for i in 0..out_w {
                let s = h_row[i];
                let d = &mut acc_row[i];
                d[0] += s[0] * vw;
                d[1] += s[1] * vw;
                d[2] += s[2] * vw;
                d[3] += s[3] * vw;
            }
        }
        write_row(out_y, &acc_row);
    }
}

/// Unpremultiplies a resampled linear pixel by its unclamped finite alpha
/// (preventing bright halos when Lanczos3 overshoots `alpha > 1.0`), clamping
/// alpha only when quantizing to `u8`.
#[inline]
fn unpremul_linear_pixel(px: [f32; 4]) -> ([f32; 3], u8) {
    let raw_a = if px[3].is_finite() { px[3] } else { 0.0 };
    if raw_a <= 1e-6 {
        return ([0.0; 3], 0);
    }
    let inv_a = 1.0 / raw_a;
    let rgb = [px[0] * inv_a, px[1] * inv_a, px[2] * inv_a];
    let au = (raw_a.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    (rgb, au)
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn encode_linear_rgb(
    rgb: [f32; 3],
    au: u8,
    x: usize,
    y: usize,
    peak: f32,
    needs_tone_map: bool,
    needs_gamut_map: bool,
    dither: bool,
    u8_lut: &[u8; 4096],
    f32_lut: &[f32; 4096],
) -> egui::Color32 {
    if au == 0 {
        return egui::Color32::TRANSPARENT;
    }
    let mapped = if needs_tone_map {
        sdr_output_map(rgb, peak)
    } else if needs_gamut_map {
        gamut_map_oklab(rgb)
    } else {
        rgb
    };
    let (r, g, b) = if dither {
        (
            linear_to_srgb_u8_dithered_with_lut(mapped[0], x, y, f32_lut),
            linear_to_srgb_u8_dithered_with_lut(mapped[1], x, y, f32_lut),
            linear_to_srgb_u8_dithered_with_lut(mapped[2], x, y, f32_lut),
        )
    } else {
        (
            linear_to_srgb_u8_with_lut(mapped[0], u8_lut),
            linear_to_srgb_u8_with_lut(mapped[1], u8_lut),
            linear_to_srgb_u8_with_lut(mapped[2], u8_lut),
        )
    };
    egui::Color32::from_rgba_unmultiplied(r, g, b, au)
}

#[allow(clippy::too_many_arguments)]
fn stream_to_color_image(
    src_w: usize,
    src_h: usize,
    out_w: usize,
    out_h: usize,
    source_size: egui::Vec2,
    dither_base: bool,
    linearizer: &mut RowLinearizer,
    mut read_linear_row: impl FnMut(&mut RowLinearizer, usize, &mut [[f32; 4]]),
) -> egui::ColorImage {
    let mut peak = 1.0_f32;
    let mut scan_row = if linearizer.needs_hdr_peak_scan() {
        let mut row = vec![[0.0_f32; 4]; src_w];
        for y in 0..src_h {
            read_linear_row(linearizer, y, &mut row);
            for px in &row {
                if px[3] <= 1e-6 {
                    continue;
                }
                peak = peak.max(luma709([px[0], px[1], px[2]]));
            }
        }
        row
    } else {
        Vec::new()
    };

    let needs_tone_map = peak > 1.001;
    let needs_gamut_map = linearizer.is_wide_gamut();
    let dither = dither_base || needs_tone_map;
    let u8_lut = &*LINEAR_TO_SRGB_U8_LUT;
    let f32_lut = &*LINEAR_TO_SRGB_F32_LUT;
    let mut pixels = Vec::with_capacity(out_w.saturating_mul(out_h));

    if out_w == src_w && out_h == src_h {
        scan_row.resize(src_w, [0.0_f32; 4]);
        for y in 0..src_h {
            read_linear_row(linearizer, y, &mut scan_row);
            for (x, px) in scan_row.iter().enumerate() {
                let a = if px[3].is_finite() {
                    px[3].clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let au = (a * 255.0 + 0.5) as u8;
                pixels.push(encode_linear_rgb(
                    [px[0], px[1], px[2]],
                    au,
                    x,
                    y,
                    peak,
                    needs_tone_map,
                    needs_gamut_map,
                    dither,
                    u8_lut,
                    f32_lut,
                ));
            }
        }
    } else {
        drop(scan_row);
        stream_resample_premultiplied(
            src_w,
            src_h,
            out_w,
            out_h,
            |y, dst_row| {
                read_linear_row(linearizer, y, dst_row);
                for px in dst_row.iter_mut() {
                    if px[3] == 1.0 {
                        continue;
                    }
                    let a = if px[3].is_finite() {
                        px[3].clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    px[0] *= a;
                    px[1] *= a;
                    px[2] *= a;
                    px[3] = a;
                }
            },
            |out_y, acc_row| {
                for (out_x, &px) in acc_row.iter().enumerate() {
                    let (rgb, au) = unpremul_linear_pixel(px);
                    pixels.push(encode_linear_rgb(
                        rgb,
                        au,
                        out_x,
                        out_y,
                        peak,
                        needs_tone_map,
                        needs_gamut_map,
                        dither,
                        u8_lut,
                        f32_lut,
                    ));
                }
            },
        );
    }

    egui::ColorImage::new([out_w, out_h], pixels).with_source_size(source_size)
}

#[inline]
fn unpack_u8(px: &[u8]) -> (u8, u8, u8, u8) {
    match *px {
        [l] => (l, l, l, 255),
        [l, a] => (l, l, l, a),
        [r, g, b] => (r, g, b, 255),
        [r, g, b, a] => (r, g, b, a),
        _ => (0, 0, 0, 255),
    }
}

/// Converts raw 8-bit pixels (`1..=4` channels) with optional ICC/CICP color
/// management and linear-light premultiplied-alpha resampling into an
/// [`egui::ColorImage`].
pub(crate) fn process_srgb_bytes(
    pixels: &[u8],
    [width, height]: [u32; 2],
    channels: usize,
    [out_w, out_h]: [u32; 2],
    icc: Option<&[u8]>,
    cicp: Option<moxcms::CicpProfile>,
    source_size: egui::Vec2,
) -> egui::ColorImage {
    let (w, h, ow, oh) = (
        width as usize,
        height as usize,
        out_w as usize,
        out_h as usize,
    );
    let Some(needed) = w.checked_mul(h).and_then(|n| n.checked_mul(channels)) else {
        return egui::ColorImage::filled([ow.max(1), oh.max(1)], egui::Color32::TRANSPARENT)
            .with_source_size(source_size);
    };
    if w == 0
        || h == 0
        || ow == 0
        || oh == 0
        || !(1..=4).contains(&channels)
        || pixels.len() < needed
    {
        return egui::ColorImage::filled([ow.max(1), oh.max(1)], egui::Color32::TRANSPARENT)
            .with_source_size(source_size);
    }

    let plan = resolve_source_plan(icc, cicp);
    if matches!(plan, LinearSourcePlan::Srgb) && w == ow && h == oh {
        let data = &pixels[..needed];
        let image = match channels {
            1 => egui::ColorImage::from_gray([ow, oh], data),
            3 => egui::ColorImage::from_rgb([ow, oh], data),
            4 => egui::ColorImage::from_rgba_unmultiplied([ow, oh], data),
            _ => {
                let out: Vec<egui::Color32> = data
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&[l, a]| egui::Color32::from_rgba_unmultiplied(l, l, l, a))
                    .collect();
                egui::ColorImage::new([ow, oh], out)
            }
        };
        return image.with_source_size(source_size);
    }

    let mut linearizer = RowLinearizer::new(plan, true, false);
    let stride = w * channels;
    stream_to_color_image(
        w,
        h,
        ow,
        oh,
        source_size,
        false,
        &mut linearizer,
        |lin, y, dst_row| {
            lin.linearize_u8_row(&pixels[y * stride..(y + 1) * stride], channels, dst_row);
        },
    )
}

fn read_dynamic_row(image: &image::DynamicImage, y: usize, dst: &mut [[f32; 4]]) {
    const INV_65535: f32 = 1.0 / 65535.0;
    let w = image.width() as usize;
    match image {
        image::DynamicImage::ImageLuma16(img) => {
            for (out, &l) in dst.iter_mut().zip(&img.as_raw()[y * w..(y + 1) * w]) {
                let v = f32::from(l) * INV_65535;
                *out = [v, v, v, 1.0];
            }
        }
        image::DynamicImage::ImageLumaA16(img) => {
            for (out, px) in dst
                .iter_mut()
                .zip(img.as_raw()[y * w * 2..(y + 1) * w * 2].as_chunks::<2>().0)
            {
                let v = f32::from(px[0]) * INV_65535;
                *out = [v, v, v, f32::from(px[1]) * INV_65535];
            }
        }
        image::DynamicImage::ImageRgb16(img) => {
            for (out, px) in dst
                .iter_mut()
                .zip(img.as_raw()[y * w * 3..(y + 1) * w * 3].as_chunks::<3>().0)
            {
                *out = [
                    f32::from(px[0]) * INV_65535,
                    f32::from(px[1]) * INV_65535,
                    f32::from(px[2]) * INV_65535,
                    1.0,
                ];
            }
        }
        image::DynamicImage::ImageRgba16(img) => {
            for (out, px) in dst
                .iter_mut()
                .zip(img.as_raw()[y * w * 4..(y + 1) * w * 4].as_chunks::<4>().0)
            {
                *out = [
                    f32::from(px[0]) * INV_65535,
                    f32::from(px[1]) * INV_65535,
                    f32::from(px[2]) * INV_65535,
                    f32::from(px[3]) * INV_65535,
                ];
            }
        }
        image::DynamicImage::ImageRgb32F(img) => {
            for (out, px) in dst
                .iter_mut()
                .zip(img.as_raw()[y * w * 3..(y + 1) * w * 3].as_chunks::<3>().0)
            {
                *out = [px[0], px[1], px[2], 1.0];
            }
        }
        image::DynamicImage::ImageRgba32F(img) => {
            for (out, px) in dst
                .iter_mut()
                .zip(img.as_raw()[y * w * 4..(y + 1) * w * 4].as_chunks::<4>().0)
            {
                *out = [px[0], px[1], px[2], px[3]];
            }
        }
        _ => {
            use image::GenericImageView;
            let y32 = y as u32;
            for (x, out) in dst.iter_mut().enumerate() {
                let p = image.get_pixel(x as u32, y32).0;
                *out = [
                    f32::from(p[0]) / 255.0,
                    f32::from(p[1]) / 255.0,
                    f32::from(p[2]) / 255.0,
                    f32::from(p[3]) / 255.0,
                ];
            }
        }
    }
}

/// Converts any [`image::DynamicImage`] (8-bit, 16-bit, or float) row-by-row
/// with ICC/CICP color management and optional linear-light downscaling into an
/// SDR sRGB [`egui::ColorImage`].
pub(crate) fn process_dynamic_image(
    image: &image::DynamicImage,
    out: [u32; 2],
    icc: Option<&[u8]>,
    cicp: Option<moxcms::CicpProfile>,
    source_size: egui::Vec2,
) -> egui::ColorImage {
    let dims = [image.width(), image.height()];
    match image {
        image::DynamicImage::ImageLuma8(img) => {
            return process_srgb_bytes(img.as_raw(), dims, 1, out, icc, cicp, source_size);
        }
        image::DynamicImage::ImageLumaA8(img) => {
            return process_srgb_bytes(img.as_raw(), dims, 2, out, icc, cicp, source_size);
        }
        image::DynamicImage::ImageRgb8(img) => {
            return process_srgb_bytes(img.as_raw(), dims, 3, out, icc, cicp, source_size);
        }
        image::DynamicImage::ImageRgba8(img) => {
            return process_srgb_bytes(img.as_raw(), dims, 4, out, icc, cicp, source_size);
        }
        _ => {}
    }

    let (w, h, ow, oh) = (
        dims[0] as usize,
        dims[1] as usize,
        out[0] as usize,
        out[1] as usize,
    );
    if w == 0 || h == 0 || ow == 0 || oh == 0 {
        return egui::ColorImage::filled([ow.max(1), oh.max(1)], egui::Color32::TRANSPARENT)
            .with_source_size(source_size);
    }

    let is_float = matches!(
        image,
        image::DynamicImage::ImageRgb32F(_) | image::DynamicImage::ImageRgba32F(_)
    );
    let plan = resolve_source_plan(icc, cicp);
    let mut linearizer =
        RowLinearizer::new(plan, false, is_float && icc.is_none() && cicp.is_none());
    stream_to_color_image(
        w,
        h,
        ow,
        oh,
        source_size,
        true,
        &mut linearizer,
        |lin, y, dst_row| {
            read_dynamic_row(image, y, dst_row);
            lin.linearize_f32_row(dst_row);
        },
    )
}

/// Resizes an [`egui::ColorImage`] (sRGB-premultiplied [`egui::Color32`] pixels)
/// row-by-row in linear light with premultiplied alpha, preserving `source_size`.
pub(crate) fn resize_color_image_linear(
    image: &egui::ColorImage,
    out_w: u32,
    out_h: u32,
) -> egui::ColorImage {
    let (w, h) = (image.width(), image.height());
    let (ow, oh) = ((out_w as usize).max(1), (out_h as usize).max(1));
    if w == 0 || h == 0 {
        return egui::ColorImage::filled([ow, oh], egui::Color32::TRANSPARENT)
            .with_source_size(image.source_size());
    }
    if w == ow && h == oh {
        return image.clone();
    }

    let src_pixels = image.pixels();
    let to_lin = &*SRGB_U8_TO_LINEAR_LUT;
    let to_srgb = &*LINEAR_TO_SRGB_U8_LUT;
    let mut pixels = Vec::with_capacity(ow.saturating_mul(oh));
    stream_resample_premultiplied(
        w,
        h,
        ow,
        oh,
        |y, dst_row| {
            for (dst, px) in dst_row.iter_mut().zip(&src_pixels[y * w..(y + 1) * w]) {
                let [r, g, b, a] = px.to_srgba_unmultiplied();
                let a_lin = f32::from(a) / 255.0;
                *dst = [
                    to_lin[usize::from(r)] * a_lin,
                    to_lin[usize::from(g)] * a_lin,
                    to_lin[usize::from(b)] * a_lin,
                    a_lin,
                ];
            }
        },
        |_out_y, acc_row| {
            for &px in acc_row {
                let (rgb, au) = unpremul_linear_pixel(px);
                pixels.push(if au == 0 {
                    egui::Color32::TRANSPARENT
                } else {
                    egui::Color32::from_rgba_unmultiplied(
                        linear_to_srgb_u8_with_lut(rgb[0], to_srgb),
                        linear_to_srgb_u8_with_lut(rgb[1], to_srgb),
                        linear_to_srgb_u8_with_lut(rgb[2], to_srgb),
                        au,
                    )
                });
            }
        },
    );
    egui::ColorImage::new([ow, oh], pixels).with_source_size(image.source_size())
}

#[cfg(test)]
mod tests {
    use super::*;

    const P3_RED: [f32; 3] = [1.2249, -0.0420, -0.0196];
    const P3_GREEN: [f32; 3] = [-0.2050, 1.0392, -0.0974];
    const P3_BLUE: [f32; 3] = [-0.0005, -0.0493, 1.0558];
    const REC2020_RED: [f32; 3] = [1.6605, -0.1246, -0.0182];
    const REC2020_GREEN: [f32; 3] = [-0.5877, 1.1329, -0.1006];
    const REC2020_BLUE: [f32; 3] = [-0.0728, -0.0083, 1.1187];

    fn max_diff(a: [f32; 3], b: [f32; 3]) -> f32 {
        (a[0] - b[0])
            .abs()
            .max((a[1] - b[1]).abs())
            .max((a[2] - b[2]).abs())
    }

    fn chroma_spread(rgb: [f32; 3]) -> f32 {
        rgb[0].max(rgb[1]).max(rgb[2]) - rgb[0].min(rgb[1]).min(rgb[2])
    }

    fn oklab_hue_deg(lab: [f32; 3]) -> f32 {
        lab[2].atan2(lab[1]).to_degrees().rem_euclid(360.0)
    }

    fn hue_angle_diff(a: f32, b: f32) -> f32 {
        let d = (a - b).abs();
        d.min(360.0 - d)
    }

    fn make_png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut chunk = Vec::with_capacity(12 + data.len());
        chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
        chunk.extend_from_slice(kind);
        chunk.extend_from_slice(data);
        let mut crc = u32::MAX;
        for byte in &chunk[4..] {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ ((crc & 1).wrapping_neg() & 0xedb8_8320);
            }
        }
        chunk.extend_from_slice(&(!crc).to_be_bytes());
        chunk
    }

    fn png_with_chunk_before_idat(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut png = Vec::new();
        image::RgbImage::from_pixel(2, 2, image::Rgb([190, 190, 190]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let chunk = make_png_chunk(kind, data);
        let mut out = Vec::with_capacity(png.len() + chunk.len());
        out.extend_from_slice(&png[..33]);
        out.extend_from_slice(&chunk);
        out.extend_from_slice(&png[33..]);
        out
    }

    /// Builds a valid RGB->XYZ CLUT ICC profile that maps input `(R, G, B)` to
    /// sRGB `(B, G, R)` (channel swap) via a 2x2x2 `lut16Type` (`mft2`) AToB0 table.
    fn rgb_clut_swap_rb_icc() -> Vec<u8> {
        let mut profile = moxcms::ColorProfile::new_srgb();
        profile.red_trc = None;
        profile.green_trc = None;
        profile.blue_trc = None;
        profile.cicp = None;

        let srgb_to_xyz = moxcms::ColorProfile::new_srgb().rgb_to_xyz_matrix();
        let mut clut = Vec::with_capacity(8 * 3);
        for r in [0.0_f64, 1.0] {
            for g in [0.0_f64, 1.0] {
                for b in [0.0_f64, 1.0] {
                    // Swap R and B in output XYZ.
                    let x =
                        srgb_to_xyz.v[0][0] * b + srgb_to_xyz.v[0][1] * g + srgb_to_xyz.v[0][2] * r;
                    let y =
                        srgb_to_xyz.v[1][0] * b + srgb_to_xyz.v[1][1] * g + srgb_to_xyz.v[1][2] * r;
                    let z =
                        srgb_to_xyz.v[2][0] * b + srgb_to_xyz.v[2][1] * g + srgb_to_xyz.v[2][2] * r;
                    // ICC 16-bit XYZ PCS uses u1Fixed15Number (1.0 == 32768).
                    for v in [x, y, z] {
                        clut.push((v * 32768.0).round().clamp(0.0, 65535.0) as u16);
                    }
                }
            }
        }
        let identity_tbl: Vec<u16> = [0_u16, 65535].into_iter().cycle().take(6).collect();
        profile.lut_a_to_b_perceptual = Some(moxcms::LutWarehouse::Lut(moxcms::LutDataType {
            num_input_channels: 3,
            num_output_channels: 3,
            num_clut_grid_points: 2,
            matrix: moxcms::Matrix3d::IDENTITY,
            num_input_table_entries: 2,
            num_output_table_entries: 2,
            input_table: moxcms::LutStore::Store16(identity_tbl.clone()),
            clut_table: moxcms::LutStore::Store16(clut),
            output_table: moxcms::LutStore::Store16(identity_tbl),
            lut_type: moxcms::LutType::Lut16,
        }));
        profile.encode().expect("encode CLUT ICC")
    }

    #[test]
    fn srgb_luts_exact_roundtrip_and_non_finite_safety() {
        for v in 0..=255_u8 {
            let lin = srgb_u8_to_linear(v);
            assert!(lin.is_finite() && (0.0..=1.0).contains(&lin));
            assert_eq!(linear_to_srgb_u8(lin), v, "u8 roundtrip drifted at {v}");
        }
        assert_eq!(linear_to_srgb_u8(f32::NAN), 0);
        assert_eq!(linear_to_srgb_u8(f32::NEG_INFINITY), 0);
        assert_eq!(linear_to_srgb_u8(f32::INFINITY), 0);
        assert_eq!(linear_to_srgb_u8(-0.5), 0);
        assert_eq!(linear_to_srgb_u8(1.5), 255);
        assert_eq!(linear_to_srgb_u8_dithered(0.0, 7, 13), 0);
        assert_eq!(linear_to_srgb_u8_dithered(1.0, 7, 13), 255);
        assert_eq!(linear_to_srgb_u8_dithered(f32::NAN, 3, 5), 0);
        assert_eq!(srgb_to_linear(f32::NAN), 0.0);
        assert_eq!(linear_to_srgb(f32::INFINITY), 0.0);
    }

    #[test]
    fn oklab_gamut_and_sdr_tone_mapping_preserve_white_hue_lightness_and_monotonicity() {
        // Pure white at peak=1.0 stays exact [1.0, 1.0, 1.0] (no SDR shoulder dimming).
        assert_eq!(sdr_output_map([1.0, 1.0, 1.0], 1.0), [1.0, 1.0, 1.0]);

        // Interior sRGB colors pass through gamut_map_oklab untouched.
        for c in [[0.18, 0.18, 0.18], [0.45, 0.28, 0.20], [0.15, 0.30, 0.55]] {
            assert!(max_diff(c, gamut_map_oklab(c)) < 1e-5);
        }

        // Wide-gamut P3 & Rec.2020 primaries preserve Oklab hue (< 3 deg) & lightness (< 0.03).
        for (name, c) in [
            ("p3_red", P3_RED),
            ("p3_green", P3_GREEN),
            ("p3_blue", P3_BLUE),
            ("rec2020_red", REC2020_RED),
            ("rec2020_green", REC2020_GREEN),
            ("rec2020_blue", REC2020_BLUE),
        ] {
            let in_lab = srgb_to_oklab(c);
            let mapped = gamut_map_oklab(c);
            assert!(all_finite(mapped) && in_srgb_gamut(mapped), "{name}");
            let out_lab = srgb_to_oklab(mapped);
            let dh = hue_angle_diff(oklab_hue_deg(in_lab), oklab_hue_deg(out_lab));
            let dl = (in_lab[0] - out_lab[0]).abs();
            assert!(dh < 3.0, "{name}: hue shifted {dh:.2} deg");
            assert!(dl < 0.03, "{name}: lightness shifted {dl:.4}");
        }

        // Neutral HDR luminance ramp 0..4.0 is strictly monotone, neutral, and finite.
        let mut prev = -1.0_f32;
        for step in 0..=80 {
            let v = step as f32 * 0.05;
            let out = sdr_output_map([v, v, v], 4.0);
            assert!(all_finite(out) && in_srgb_gamut(out));
            assert!(chroma_spread(out) < 1e-4);
            let y = luma709(out);
            assert!(y >= prev - 1e-5, "non-monotone at v={v}: {prev} -> {y}");
            prev = y;
        }

        for bad in [
            [f32::NAN, 0.5, 0.5],
            [f32::INFINITY, 0.0, 0.0],
            [f32::NEG_INFINITY, f32::NAN, f32::INFINITY],
        ] {
            assert!(all_finite(gamut_map_oklab(bad)));
            assert!(all_finite(sdr_output_map(bad, 2.0)));
            assert!(all_finite(sdr_output_map(bad, f32::NAN)));
            assert_eq!(luma709(bad), 0.0);
        }
    }

    #[test]
    fn sixteen_bit_srgb_preserves_exact_white_and_primary_red() {
        let img = image::DynamicImage::ImageRgb16(
            image::ImageBuffer::from_raw(
                2,
                1,
                vec![
                    65_535, 65_535, 65_535, // #FFFFFF
                    65_535, 0, 0, // #FF0000
                ],
            )
            .unwrap(),
        );
        let out = process_dynamic_image(&img, [2, 1], None, None, egui::vec2(2.0, 1.0));
        assert_eq!(
            out.pixels()[0].to_srgba_unmultiplied(),
            [255, 255, 255, 255]
        );
        assert_eq!(out.pixels()[1].to_srgba_unmultiplied(), [255, 0, 0, 255]);
    }

    #[test]
    fn linear_trc_cicp_checkerboard_downscales_in_true_source_linear_space() {
        // PNG cICP [1, 8, 0, 1]: BT.709/sRGB primaries, Linear TRC, Identity, FullRange.
        let linear_cicp =
            extract_png_cicp(&png_with_chunk_before_idat(b"cICP", &[1, 8, 0, 1])).unwrap();
        let checker: Vec<u8> = vec![
            0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255,
        ];
        let img = process_srgb_bytes(
            &checker,
            [2, 2],
            4,
            [1, 1],
            None,
            Some(linear_cicp),
            egui::vec2(2.0, 2.0),
        );
        let px = img.pixels()[0].to_srgba_unmultiplied();
        assert!(
            (186..=189).contains(&px[0]),
            "linear-TRC 2x2 black/white checkerboard should average to ~188 sRGB, got {px:?}"
        );
    }

    #[test]
    fn display_p3_icc_maps_primaries_accurately_and_skips_srgb() {
        let p3_icc = moxcms::ColorProfile::new_display_p3()
            .encode()
            .expect("encode Display P3 ICC");

        let rgba = vec![
            255, 0, 0, 255, // P3 red
            0, 255, 0, 255, // P3 green
            0, 0, 255, 255, // P3 blue
            200, 50, 50, 128, // mid-saturated P3 red with half alpha
        ];
        let out = process_srgb_bytes(
            &rgba,
            [4, 1],
            4,
            [4, 1],
            Some(&p3_icc),
            None,
            egui::vec2(4.0, 1.0),
        );
        for (name, idx, expected_lin, dominant) in [
            ("p3_red", 0, P3_RED, 0),
            ("p3_green", 1, P3_GREEN, 1),
            ("p3_blue", 2, P3_BLUE, 2),
        ] {
            let px = out.pixels()[idx].to_srgba_unmultiplied();
            assert!(px[dominant] >= 220, "{name}: {px:?}");
            assert_ne!(
                &px[..3],
                &rgba[idx * 4..idx * 4 + 3],
                "{name}: expected perceptual Oklab gamut mapping"
            );
            let out_lin = [
                srgb_u8_to_linear(px[0]),
                srgb_u8_to_linear(px[1]),
                srgb_u8_to_linear(px[2]),
            ];
            let dh = hue_angle_diff(
                oklab_hue_deg(srgb_to_oklab(expected_lin)),
                oklab_hue_deg(srgb_to_oklab(out_lin)),
            );
            assert!(dh < 4.0, "{name}: hue shifted {dh:.2} deg ({px:?})");
        }
        let mid = out.pixels()[3].to_srgba_unmultiplied();
        assert!(mid[0] > 200 && mid[1] < 50 && mid[3] == 128, "{mid:?}");

        // Embedded sRGB ICC profile resolves directly to LinearSourcePlan::Srgb.
        let srgb_icc = moxcms::ColorProfile::new_srgb()
            .encode()
            .expect("encode sRGB ICC");
        assert!(matches!(
            resolve_source_plan(Some(&srgb_icc), None),
            LinearSourcePlan::Srgb
        ));
    }

    #[test]
    fn clut_rgb_icc_transforms_both_8bit_and_16bit_paths() {
        let clut_icc = rgb_clut_swap_rb_icc();
        assert!(matches!(
            resolve_source_plan(Some(&clut_icc), None),
            LinearSourcePlan::GeneralProfile(_)
        ));

        // 8-bit red -> blue through R<->B swap CLUT.
        let out8 = process_srgb_bytes(
            &[255, 0, 0, 200],
            [1, 1],
            4,
            [1, 1],
            Some(&clut_icc),
            None,
            egui::vec2(1.0, 1.0),
        );
        let px8 = out8.pixels()[0].to_srgba_unmultiplied();
        assert!(
            px8[2] >= 245 && px8[0] <= 10 && px8[3] == 200,
            "8-bit CLUT: {px8:?}"
        );

        // 16-bit red -> blue through the same CLUT.
        let img16 = image::DynamicImage::ImageRgba16(
            image::ImageBuffer::from_raw(1, 1, vec![65_535, 0, 0, 65_535]).unwrap(),
        );
        let out16 =
            process_dynamic_image(&img16, [1, 1], Some(&clut_icc), None, egui::vec2(1.0, 1.0));
        let px16 = out16.pixels()[0].to_srgba_unmultiplied();
        assert!(
            px16[2] >= 245 && px16[0] <= 10 && px16[3] == 255,
            "16-bit CLUT: {px16:?}"
        );
    }

    #[test]
    fn hostile_icc_profiles_fall_back_gracefully_to_srgb() {
        let p3_icc = moxcms::ColorProfile::new_display_p3().encode().unwrap();
        let truncated = &p3_icc[..p3_icc.len() / 2];
        let oversized = vec![0_u8; MAX_ICC_BYTES + 1];

        let mut cmyk = moxcms::ColorProfile::new_srgb();
        cmyk.color_space = moxcms::DataColorSpace::Cmyk;
        let cmyk_icc = cmyk.encode().unwrap();

        let mut gray = moxcms::ColorProfile::new_srgb();
        gray.color_space = moxcms::DataColorSpace::Gray;
        let gray_icc = gray.encode().unwrap();

        let mut lab = moxcms::ColorProfile::new_srgb();
        lab.color_space = moxcms::DataColorSpace::Lab;
        let lab_icc = lab.encode().unwrap();

        let mut singular = moxcms::ColorProfile::new_srgb();
        singular.cicp = None;
        singular.red_colorant = moxcms::Xyzd::default();
        singular.green_colorant = moxcms::Xyzd::default();
        singular.blue_colorant = moxcms::Xyzd::default();
        let singular_icc = singular.encode().unwrap();

        // Collinear non-zero colorants pass `is_matrix_shaper()` and exercise `det3x3 <= 1e-6`.
        let mut collinear = moxcms::ColorProfile::new_srgb();
        collinear.cicp = None;
        let same = moxcms::Xyzd::new(0.3, 0.3, 0.3);
        collinear.red_colorant = same;
        collinear.green_colorant = same;
        collinear.blue_colorant = same;
        assert!(collinear.is_matrix_shaper());
        let collinear_icc = collinear.encode().unwrap();

        for bad_icc in [
            &[][..],
            b"not-a-valid-icc",
            truncated,
            oversized.as_slice(),
            cmyk_icc.as_slice(),
            gray_icc.as_slice(),
            lab_icc.as_slice(),
            singular_icc.as_slice(),
            collinear_icc.as_slice(),
        ] {
            assert!(matches!(
                resolve_source_plan(Some(bad_icc), None),
                LinearSourcePlan::Srgb
            ));
            let out = process_srgb_bytes(
                &[42, 84, 126, 200],
                [1, 1],
                4,
                [1, 1],
                Some(bad_icc),
                None,
                egui::vec2(1.0, 1.0),
            );
            assert_eq!(out.pixels()[0].to_srgba_unmultiplied(), [42, 84, 126, 200]);
        }
    }

    #[test]
    fn hostile_png_cicp_chunks_are_rejected_and_hdr_cicp_tonemaps_cleanly() {
        // Empty / truncated / overflowing chunk length.
        assert!(extract_png_cicp(&[]).is_none());
        assert!(extract_png_cicp(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]).is_none());
        let mut overflow = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        overflow.extend_from_slice(&u32::MAX.to_be_bytes());
        overflow.extend_from_slice(b"cICP\x09\x10\x00\x01");
        assert!(extract_png_cicp(&overflow).is_none());

        // Malformed cICP (len != 4) followed by a valid cICP must NOT continue scanning.
        let mut malformed_then_valid = Vec::new();
        image::RgbImage::from_pixel(2, 2, image::Rgb([190, 190, 190]))
            .write_to(
                &mut std::io::Cursor::new(&mut malformed_then_valid),
                image::ImageFormat::Png,
            )
            .unwrap();
        let mut stitched = Vec::new();
        stitched.extend_from_slice(&malformed_then_valid[..33]);
        stitched.extend_from_slice(&make_png_chunk(b"cICP", &[9, 16, 0, 1, 0])); // len == 5
        stitched.extend_from_slice(&make_png_chunk(b"cICP", &[9, 16, 0, 1])); // valid
        stitched.extend_from_slice(&malformed_then_valid[33..]);
        assert!(extract_png_cicp(&stitched).is_none());

        // Post-IDAT cICP is ignored.
        let iend_pos = malformed_then_valid.len() - 12;
        let mut with_post = Vec::new();
        with_post.extend_from_slice(&malformed_then_valid[..iend_pos]);
        with_post.extend_from_slice(&make_png_chunk(b"cICP", &[9, 16, 0, 1]));
        with_post.extend_from_slice(&malformed_then_valid[iend_pos..]);
        assert!(extract_png_cicp(&with_post).is_none());

        // Non-zero matrix_coefficients, narrow full_range (0), XYZ primaries (10), reserved.
        for bad in [
            [9, 16, 1, 1],   // non-Identity matrix
            [9, 16, 0, 0],   // narrow range
            [10, 13, 0, 1],  // XYZ primaries
            [255, 16, 0, 1], // reserved primaries
            [9, 255, 0, 1],  // reserved transfer
        ] {
            assert!(
                extract_png_cicp(&png_with_chunk_before_idat(b"cICP", &bad)).is_none(),
                "expected rejection for cICP {bad:?}"
            );
        }

        // Valid BT.2020 PQ and BT.2020 HLG tone-map cleanly without washout.
        let pq_cicp =
            extract_png_cicp(&png_with_chunk_before_idat(b"cICP", &[9, 16, 0, 1])).unwrap();
        let pq_out = process_srgb_bytes(
            &[0, 0, 0, 255, 148, 148, 148, 255, 192, 192, 192, 255],
            [3, 1],
            4,
            [3, 1],
            None,
            Some(pq_cicp),
            egui::vec2(3.0, 1.0),
        );
        let [p0, p1, p2] = [
            pq_out.pixels()[0].r(),
            pq_out.pixels()[1].r(),
            pq_out.pixels()[2].r(),
        ];
        assert!(
            p0 == 0 && p1 >= 200 && p2 > p1,
            "PQ ramp: [{p0}, {p1}, {p2}]"
        );

        let hlg_cicp =
            extract_png_cicp(&png_with_chunk_before_idat(b"cICP", &[9, 18, 0, 1])).unwrap();
        let hlg_img = image::DynamicImage::ImageRgb16(
            image::ImageBuffer::from_raw(
                3,
                1,
                vec![
                    32_768, 32_768, 32_768, // 0.5
                    49_152, 49_152, 49_152, // 0.75 (203 nits SDR white)
                    65_535, 65_535, 65_535, // 1.0 (1000 nits HDR peak)
                ],
            )
            .unwrap(),
        );
        let hlg_out =
            process_dynamic_image(&hlg_img, [3, 1], None, Some(hlg_cicp), egui::vec2(3.0, 1.0));
        let [h0, h1, h2] = [
            hlg_out.pixels()[0].r(),
            hlg_out.pixels()[1].r(),
            hlg_out.pixels()[2].r(),
        ];
        assert!(
            h0 < h1 && h1 < h2 && h1 >= 210,
            "HLG ramp: [{h0}, {h1}, {h2}]"
        );
    }

    #[test]
    fn linear_downscale_checkerboard_alpha_edges_and_lanczos_overshoot() {
        // 2x2 black/white checkerboard -> 1x1 averages to linear 0.5 -> sRGB ~188 (not 128).
        let checker_2x2: Vec<u8> = vec![
            0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255,
        ];
        let out = process_srgb_bytes(
            &checker_2x2,
            [2, 2],
            4,
            [1, 1],
            None,
            None,
            egui::vec2(2.0, 2.0),
        );
        let px = out.pixels()[0].to_srgba_unmultiplied();
        assert!(
            (186..=189).contains(&px[0]) && px[0] == px[1] && px[1] == px[2] && px[3] == 255,
            "expected ~188 linear average, got {px:?}"
        );

        // Large downscale (>3x continuous area filter): 8x8 checkerboard -> 2x2.
        let mut checker_8x8 = Vec::with_capacity(8 * 8 * 3);
        for y in 0..8 {
            for x in 0..8 {
                let v = if (x + y) % 2 == 0 { 0_u8 } else { 255_u8 };
                checker_8x8.extend_from_slice(&[v, v, v]);
            }
        }
        let out_2x2 = process_srgb_bytes(
            &checker_8x8,
            [8, 8],
            3,
            [2, 2],
            None,
            None,
            egui::vec2(8.0, 8.0),
        );
        for px in out_2x2.pixels() {
            assert!(
                (186..=189).contains(&px.r()),
                "8x8->2x2 linear area average should be ~188, got {px:?}"
            );
        }

        // Opaque red beside transparent blue stays pure red with ~50% alpha.
        let edge_2x1: Vec<u8> = vec![255, 0, 0, 255, 0, 0, 255, 0];
        let src_size = egui::vec2(200.0, 100.0);
        let color_img =
            egui::ColorImage::from_rgba_unmultiplied([2, 1], &edge_2x1).with_source_size(src_size);
        let resized = resize_color_image_linear(&color_img, 1, 1);
        assert_eq!(resized.resolution(), [1, 1]);
        assert_eq!(resized.source_size(), src_size);
        let unmul = resized.pixels()[0].to_srgba_unmultiplied();
        assert!(unmul[0] >= 250 && unmul[2] <= 2 && (126..=129).contains(&unmul[3]));

        // Lanczos3 alpha overshoot (`raw_a > 1.0`): dividing by unclamped raw_a
        // preserves exact colour (linear 0.5) instead of producing a bright halo.
        let (rgb, au) = unpremul_linear_pixel([0.55, 0.55, 0.55, 1.10]);
        assert_eq!(au, 255);
        assert!(
            (rgb[0] - 0.5).abs() < 1e-5,
            "bright halo from clamped alpha: {rgb:?}"
        );

        // End-to-end Lanczos3 step edge (8x1 transparent / opaque mid-grey -> 6x1):
        // opaque pixels where Lanczos3 overshoots `raw_a > 1.0` stay at 188 (no bright halo).
        let mut step = Vec::with_capacity(8 * 4);
        for x in 0..8 {
            if x < 4 {
                step.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                step.extend_from_slice(&[188, 188, 188, 255]);
            }
        }
        let step_out =
            process_srgb_bytes(&step, [8, 1], 4, [6, 1], None, None, egui::vec2(8.0, 1.0));
        let mut saw_opaque = false;
        for px in step_out.pixels() {
            if px.a() == 255 {
                saw_opaque = true;
                assert!(
                    (i16::from(px.r()) - 188).abs() <= 1,
                    "Lanczos3 overshoot created halo on opaque pixel: {px:?}"
                );
            }
        }
        assert!(saw_opaque, "step edge should produce opaque pixels");
    }

    #[test]
    fn png_srgb_cicp_takes_priority_over_display_p3_iccp() {
        let p3_icc = moxcms::ColorProfile::new_display_p3()
            .encode()
            .expect("encode Display P3 ICC");

        // PNG Third Edition: valid cICP takes precedence over iCCP, even for plain sRGB.
        let mut png = Vec::new();
        image::RgbImage::from_pixel(1, 1, image::Rgb([255, 0, 0]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let cicp_chunk = make_png_chunk(b"cICP", &[1, 13, 0, 1]);
        let mut iccp_payload = b"Display P3\0\0".to_vec();
        // Minimal zlib-stored block for the iCCP chunk fixture (we pass raw p3_icc to the API).
        iccp_payload.extend_from_slice(&[
            0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01,
        ]);
        let iccp_chunk = make_png_chunk(b"iCCP", &iccp_payload);
        let mut with_both = Vec::with_capacity(png.len() + cicp_chunk.len() + iccp_chunk.len());
        with_both.extend_from_slice(&png[..33]);
        with_both.extend_from_slice(&cicp_chunk);
        with_both.extend_from_slice(&iccp_chunk);
        with_both.extend_from_slice(&png[33..]);

        let srgb_cicp = extract_png_cicp(&with_both).expect("extract sRGB cICP");
        assert!(is_plain_srgb_cicp(srgb_cicp));
        assert!(matches!(
            resolve_source_plan(Some(&p3_icc), Some(srgb_cicp)),
            LinearSourcePlan::Srgb
        ));

        let with_cicp = process_srgb_bytes(
            &[255, 0, 0, 255],
            [1, 1],
            4,
            [1, 1],
            Some(&p3_icc),
            Some(srgb_cicp),
            egui::vec2(1.0, 1.0),
        );
        let without_cicp = process_srgb_bytes(
            &[255, 0, 0, 255],
            [1, 1],
            4,
            [1, 1],
            Some(&p3_icc),
            None,
            egui::vec2(1.0, 1.0),
        );
        assert_eq!(
            with_cicp.pixels()[0].to_srgba_unmultiplied(),
            [255, 0, 0, 255],
            "sRGB cICP must take precedence over Display P3 iCCP"
        );
        assert_ne!(
            without_cicp.pixels()[0].to_srgba_unmultiplied(),
            [255, 0, 0, 255],
            "Display P3 iCCP alone must gamut-map P3 red"
        );
    }

    #[test]
    fn hdr_peak_scan_ignores_fully_transparent_pixels() {
        let pq_cicp =
            extract_png_cicp(&png_with_chunk_before_idat(b"cICP", &[9, 16, 0, 1])).unwrap();
        let transparent_dark = process_srgb_bytes(
            &[148, 148, 148, 255, 0, 0, 0, 0],
            [2, 1],
            4,
            [2, 1],
            None,
            Some(pq_cicp),
            egui::vec2(2.0, 1.0),
        );
        let transparent_10k_nits = process_srgb_bytes(
            &[148, 148, 148, 255, 255, 255, 255, 0],
            [2, 1],
            4,
            [2, 1],
            None,
            Some(pq_cicp),
            egui::vec2(2.0, 1.0),
        );
        let opaque_10k_nits = process_srgb_bytes(
            &[148, 148, 148, 255, 255, 255, 255, 255],
            [2, 1],
            4,
            [2, 1],
            None,
            Some(pq_cicp),
            egui::vec2(2.0, 1.0),
        );

        assert_eq!(
            transparent_10k_nits.pixels()[0],
            transparent_dark.pixels()[0],
            "invisible RGB behind alpha==0 must not raise HDR peak and darken visible highlights"
        );
        assert_eq!(transparent_10k_nits.pixels()[1], egui::Color32::TRANSPARENT);
        assert!(
            opaque_10k_nits.pixels()[0].r() < transparent_dark.pixels()[0].r(),
            "an opaque 10000-nit pixel should engage the highlight shoulder and lower SDR white"
        );
    }

    #[test]
    fn unscaled_srgb_fast_path_handles_all_channel_counts() {
        let src = egui::vec2(2.0, 1.0);
        let l8 = process_srgb_bytes(&[40, 200], [2, 1], 1, [2, 1], None, None, src);
        assert_eq!(l8.source_size(), src);
        assert_eq!(l8.pixels()[0].to_srgba_unmultiplied(), [40, 40, 40, 255]);
        assert_eq!(l8.pixels()[1].to_srgba_unmultiplied(), [200, 200, 200, 255]);

        let la8 = process_srgb_bytes(&[40, 128, 200, 0], [2, 1], 2, [2, 1], None, None, src);
        assert_eq!(la8.pixels()[0].to_srgba_unmultiplied(), [40, 40, 40, 128]);
        assert_eq!(la8.pixels()[1], egui::Color32::TRANSPARENT);

        let rgb8 = process_srgb_bytes(
            &[10, 20, 30, 200, 210, 220],
            [2, 1],
            3,
            [2, 1],
            None,
            None,
            src,
        );
        assert_eq!(rgb8.pixels()[0].to_srgba_unmultiplied(), [10, 20, 30, 255]);
        assert_eq!(
            rgb8.pixels()[1].to_srgba_unmultiplied(),
            [200, 210, 220, 255]
        );

        let rgba8 = process_srgb_bytes(
            &[10, 20, 30, 128, 200, 210, 220, 255],
            [2, 1],
            4,
            [2, 1],
            None,
            None,
            src,
        );
        assert_eq!(rgba8.pixels()[0].to_srgba_unmultiplied(), [10, 20, 30, 128]);
        assert_eq!(
            rgba8.pixels()[1].to_srgba_unmultiplied(),
            [200, 210, 220, 255]
        );
    }

    /// Builds a valid-looking ICC profile based on Display P3 with the given
    /// string tags pointing to a single shared `mluc` payload where every
    /// record aliases the same UTF-16BE string slice.
    fn icc_with_mluc_bomb(
        tag_sigs: &[[u8; 4]],
        declared_record_count: u32,
        written_records: usize,
        shared_string_bytes: usize,
    ) -> Vec<u8> {
        let base = moxcms::ColorProfile::new_display_p3()
            .encode()
            .expect("encode Display P3");
        let base_tag_count =
            u32::from_be_bytes([base[128], base[129], base[130], base[131]]) as usize;
        let base_table_end = 132 + base_tag_count * 12;

        // Keep existing non-colliding tags from the valid Display P3 profile.
        let mut kept_tags: Vec<([u8; 4], Vec<u8>)> = Vec::new();
        for entry in base[132..base_table_end].as_chunks::<12>().0 {
            let sig = [entry[0], entry[1], entry[2], entry[3]];
            if tag_sigs.contains(&sig) {
                continue;
            }
            let off = u32::from_be_bytes([entry[4], entry[5], entry[6], entry[7]]) as usize;
            let len = u32::from_be_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
            kept_tags.push((sig, base[off..off + len].to_vec()));
        }

        // Build the `mluc` payload: 16-byte header + N 12-byte records + 1 shared UTF-16BE string.
        let string_offset = (16 + written_records * 12) as u32;
        let mut mluc = Vec::with_capacity(string_offset as usize + shared_string_bytes);
        mluc.extend_from_slice(b"mluc");
        mluc.extend_from_slice(&0u32.to_be_bytes());
        mluc.extend_from_slice(&declared_record_count.to_be_bytes());
        mluc.extend_from_slice(&12u32.to_be_bytes());
        for _ in 0..written_records {
            mluc.extend_from_slice(b"enUS");
            mluc.extend_from_slice(&(shared_string_bytes as u32).to_be_bytes());
            mluc.extend_from_slice(&string_offset.to_be_bytes());
        }
        for _ in 0..(shared_string_bytes / 2) {
            mluc.extend_from_slice(&[0x00, b'A']);
        }

        let total_tags = kept_tags.len() + tag_sigs.len();
        let data_start = 132 + total_tags * 12;
        let mut out = Vec::new();
        out.extend_from_slice(&base[..128]);
        out.extend_from_slice(&(total_tags as u32).to_be_bytes());

        // Write tag table entries (payloads aligned to 4 bytes).
        let mut cursor = data_start;
        let mut payload_buf = Vec::new();
        for (sig, data) in &kept_tags {
            out.extend_from_slice(sig);
            out.extend_from_slice(&(cursor as u32).to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            payload_buf.extend_from_slice(data);
            while !payload_buf.len().is_multiple_of(4) {
                payload_buf.push(0);
            }
            cursor = data_start + payload_buf.len();
        }
        let mluc_offset = cursor;
        payload_buf.extend_from_slice(&mluc);
        while !payload_buf.len().is_multiple_of(4) {
            payload_buf.push(0);
        }
        for sig in tag_sigs {
            out.extend_from_slice(sig);
            out.extend_from_slice(&(mluc_offset as u32).to_be_bytes());
            out.extend_from_slice(&(mluc.len() as u32).to_be_bytes());
        }
        out.extend_from_slice(&payload_buf);
        let total_len = out.len() as u32;
        out[0..4].copy_from_slice(&total_len.to_be_bytes());
        out
    }

    #[test]
    fn icc_mluc_quadratic_expansion_bomb_is_rejected_before_moxcms() {
        // 1. Tiny (< 64 KiB) completely valid ICC profile: 5 string tags all
        //    pointing to a 2,000-record `mluc` payload = 10,000 total records
        //    each referencing the same 32 KiB UTF-16 string (~320 MiB expansion!).
        let aliased_10k_bomb = icc_with_mluc_bomb(
            &[*b"desc", *b"cprt", *b"vued", *b"dmnd", *b"dmdd"],
            2_000,
            2_000,
            32 * 1024,
        );
        assert!(
            aliased_10k_bomb.len() < 64 * 1024,
            "aliased 10,000-record bomb should fit under 64 KiB, got {}",
            aliased_10k_bomb.len()
        );
        assert!(
            !icc_within_mluc_bounds(&aliased_10k_bomb),
            "10,000-record ~320 MiB mluc bomb must be rejected before moxcms"
        );
        assert!(matches!(
            resolve_source_plan(Some(&aliased_10k_bomb), None),
            LinearSourcePlan::Srgb
        ));

        // 2. Single `mluc` tag declaring 10,000 records pointing at a 32 KiB
        //    UTF-16 string in a < 64 KiB profile.
        let single_10k_bomb = icc_with_mluc_bomb(&[*b"desc"], 10_000, 1_000, 32 * 1024);
        assert!(single_10k_bomb.len() < 64 * 1024);
        assert!(!icc_within_mluc_bounds(&single_10k_bomb));
        assert!(matches!(
            resolve_source_plan(Some(&single_10k_bomb), None),
            LinearSourcePlan::Srgb
        ));

        // 3. Single `mluc` tag under the record-count cap (128 <= 256) where
        //    each record aliases a 32 KiB UTF-16 string (4 MiB > 256 KiB cap).
        let byte_cap_bomb = icc_with_mluc_bomb(&[*b"desc"], 128, 128, 32 * 1024);
        assert!(byte_cap_bomb.len() < 64 * 1024);
        assert!(
            !icc_within_mluc_bounds(&byte_cap_bomb),
            "aggregate mluc UTF-16 length > 256 KiB must be rejected"
        );
        assert!(matches!(
            resolve_source_plan(Some(&byte_cap_bomb), None),
            LinearSourcePlan::Srgb
        ));

        // 4. Excessive tag count (> MAX_ICC_TAGS) is rejected cleanly.
        let mut many_tags = moxcms::ColorProfile::new_display_p3()
            .encode()
            .expect("encode Display P3");
        many_tags[128..132].copy_from_slice(&((MAX_ICC_TAGS + 1) as u32).to_be_bytes());
        many_tags.resize(132 + (MAX_ICC_TAGS + 1) * 12, 0);
        assert!(!icc_within_mluc_bounds(&many_tags));
        assert!(matches!(
            resolve_source_plan(Some(&many_tags), None),
            LinearSourcePlan::Srgb
        ));

        // 5. Real Display P3, Adobe RGB, and sRGB ICC profiles still parse normally.
        let p3_icc = moxcms::ColorProfile::new_display_p3()
            .encode()
            .expect("encode Display P3");
        assert!(icc_within_mluc_bounds(&p3_icc));
        assert!(matches!(
            resolve_source_plan(Some(&p3_icc), None),
            LinearSourcePlan::MatrixShaper {
                wide_gamut: true,
                ..
            }
        ));

        let adobe_icc = moxcms::ColorProfile::new_adobe_rgb()
            .encode()
            .expect("encode Adobe RGB");
        assert!(icc_within_mluc_bounds(&adobe_icc));
        assert!(matches!(
            resolve_source_plan(Some(&adobe_icc), None),
            LinearSourcePlan::MatrixShaper {
                wide_gamut: true,
                ..
            }
        ));

        let srgb_icc = moxcms::ColorProfile::new_srgb()
            .encode()
            .expect("encode sRGB");
        assert!(icc_within_mluc_bounds(&srgb_icc));
        assert!(
            moxcms::ColorProfile::new_from_slice_with_options(&srgb_icc, ICC_PARSING_OPTIONS)
                .is_ok()
        );
        assert!(matches!(
            resolve_source_plan(Some(&srgb_icc), None),
            LinearSourcePlan::Srgb
        ));
    }
}
