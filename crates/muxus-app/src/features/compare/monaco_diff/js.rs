//! What JavaScript does that the diff's decisions hang on: which characters `trim` and `\s`
//! take for whitespace, and the value of `Math.log` to the last bit.

use muxus_core::js::is_js_whitespace;

/// Whether `String.prototype.trim` and the `\s` of a regular expression take this UTF-16
/// code unit for whitespace. Half of a surrogate pair never is.
pub(super) fn is_whitespace(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(is_js_whitespace)
}

/// `String.prototype.trimStart` on UTF-16 code units.
pub(super) fn trim_start(units: &[u16]) -> &[u16] {
    let start = units
        .iter()
        .position(|unit| !is_whitespace(*unit))
        .unwrap_or(units.len());
    &units[start..]
}

/// `String.prototype.trimEnd` on UTF-16 code units.
pub(super) fn trim_end(units: &[u16]) -> &[u16] {
    let end = units
        .iter()
        .rposition(|unit| !is_whitespace(*unit))
        .map_or(0, |last| last + 1);
    &units[..end]
}

/// `String.prototype.trim` on UTF-16 code units.
pub(super) fn trim(units: &[u16]) -> &[u16] {
    trim_end(trim_start(units))
}

/// `Math.log` as V8 computes it: its `ieee754::log` is fdlibm's `__ieee754_log`, and this is
/// that function operation for operation, so the result is the same double. The line
/// alignment adds such logarithms up and compares the sums for equality; the platform's own
/// `ln` may round the last bit the other way and so choose another of two equally long
/// alignments.
///
/// fdlibm's notice:
///
/// Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.
///
/// Developed at SunSoft, a Sun Microsystems, Inc. business.
/// Permission to use, copy, modify, and distribute this
/// software is freely granted, provided that this notice
/// is preserved.
pub(super) fn ln(x: f64) -> f64 {
    // fdlibm's constants by their bits, as it lists them beside the decimal numbers.
    // 6.93147180369123816490e-01 and 1.90821492927058770002e-10: ln 2 in two parts.
    const LN2_HI: f64 = f64::from_bits(0x3fe6_2e42_fee0_0000);
    const LN2_LO: f64 = f64::from_bits(0x3dea_39ef_3579_3c76);
    // 2^54.
    const TWO54: f64 = f64::from_bits(0x4350_0000_0000_0000);
    // 6.666666666666735130e-01, 3.999999999940941908e-01, 2.857142874366239149e-01,
    // 2.222219843214978396e-01, 1.818357216161805012e-01, 1.531383769920937332e-01 and
    // 1.479819860511658591e-01.
    const LG1: f64 = f64::from_bits(0x3fe5_5555_5555_5593);
    const LG2: f64 = f64::from_bits(0x3fd9_9999_9997_fa04);
    const LG3: f64 = f64::from_bits(0x3fd2_4924_9422_9359);
    const LG4: f64 = f64::from_bits(0x3fcc_71c5_1d8e_78af);
    const LG5: f64 = f64::from_bits(0x3fc7_4664_96cb_03de);
    const LG6: f64 = f64::from_bits(0x3fc3_9a09_d078_c69f);
    const LG7: f64 = f64::from_bits(0x3fc2_f112_df3e_5244);
    // fdlibm's 0.33333333333333333.
    const THIRD: f64 = f64::from_bits(0x3fd5_5555_5555_5555);

    // The high word as a signed number, the low word.
    let words = |x: f64| ((x.to_bits() >> 32) as u32 as i32, x.to_bits() as u32);
    let mut x = x;
    let (mut hx, lx) = words(x);
    let mut k: i32 = 0;
    if hx < 0x0010_0000 {
        // Below 2^-1022.
        if ((hx & 0x7fff_ffff) as u32 | lx) == 0 {
            return f64::NEG_INFINITY;
        }
        if hx < 0 {
            return f64::NAN;
        }
        // A subnormal number is scaled up.
        k -= 54;
        x *= TWO54;
        hx = words(x).0;
    }
    if hx >= 0x7ff0_0000 {
        return x + x;
    }
    k += (hx >> 20) - 1023;
    hx &= 0x000f_ffff;
    let mut i = (hx + 0x9_5f64) & 0x10_0000;
    // x or x/2, brought between sqrt(2)/2 and sqrt(2).
    let high = (hx | (i ^ 0x3ff0_0000)) as u32;
    x = f64::from_bits((u64::from(high) << 32) | (x.to_bits() & 0xffff_ffff));
    k += i >> 20;
    let f = x - 1.0;
    let dk = f64::from(k);
    if (0x000f_ffff & (2 + hx)) < 3 {
        // |f| is below 2^-20.
        if f == 0.0 {
            if k == 0 {
                return 0.0;
            }
            return dk * LN2_HI + dk * LN2_LO;
        }
        let r = f * f * (0.5 - THIRD * f);
        if k == 0 {
            return f - r;
        }
        return dk * LN2_HI - ((r - dk * LN2_LO) - f);
    }
    let s = f / (2.0 + f);
    let z = s * s;
    i = hx - 0x6_147a;
    let w = z * z;
    let j = 0x6_b851 - hx;
    let t1 = w * (LG2 + w * (LG4 + w * LG6));
    let t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
    i |= j;
    let r = t2 + t1;
    if i > 0 {
        let hfsq = 0.5 * f * f;
        if k == 0 {
            f - (hfsq - s * (hfsq + r))
        } else {
            dk * LN2_HI - ((hfsq - (s * (hfsq + r) + dk * LN2_LO)) - f)
        }
    } else if k == 0 {
        f - s * (f - r)
    } else {
        dk * LN2_HI - ((s * (f - r) - dk * LN2_LO) - f)
    }
}

/// `Math.pow(x, 1.5)` for the one comparison that uses it
/// (`removeVeryShortMatchingTextBetweenLongDiffs`), as a product with the square root, which
/// every platform rounds the same way. It may differ from V8's `pow` in the last bits, and
/// that cannot change the comparison: its two sides are sums of such powers of whole numbers
/// up to 130, and of all those sums the one nearest to the threshold is 1.4e-4 away from it,
/// ten million times the rounding error.
pub(super) fn pow_1_5(x: f64) -> f64 {
    x * x.sqrt()
}
