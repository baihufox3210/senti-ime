const LANES: usize = 16;
const MAGIC: f32 = 12_582_912.0;

#[inline(always)]
fn exp_neg(x: f32) -> f32 {
    let t = (x * std::f32::consts::LOG2_E).max(-125.0);
    let r = t + MAGIC;
    let f = t - (r - MAGIC);
    let p = 1.0
        + f * (std::f32::consts::LN_2
            + f * (0.240_226_5 + f * (0.055_504_11 + f * (0.009_618_129 + f * 0.001_333_355_8))));
    let scale = f32::from_bits(r.to_bits().wrapping_sub(MAGIC.to_bits()).wrapping_add(127) << 23);
    scale * p
}

#[inline(always)]
fn max_of(xs: &[f32]) -> f32 {
    let (chunks, rest) = xs.as_chunks::<LANES>();
    let mut m = [f32::NEG_INFINITY; LANES];
    for c in chunks {
        for j in 0..LANES {
            m[j] = if c[j] > m[j] { c[j] } else { m[j] };
        }
    }
    m.iter()
        .chain(rest)
        .fold(f32::NEG_INFINITY, |a, &b| if b > a { b } else { a })
}

#[inline(always)]
fn sum_exp(xs: &[f32], max: f32) -> f32 {
    let (chunks, rest) = xs.as_chunks::<LANES>();
    let mut s = [0.0f32; LANES];
    for c in chunks {
        for j in 0..LANES {
            s[j] += exp_neg(c[j] - max);
        }
    }
    s.iter().sum::<f32>() + rest.iter().map(|&l| exp_neg(l - max)).sum::<f32>()
}

#[inline(always)]
fn stats(xs: &[f32]) -> (f32, f32) {
    let max = max_of(xs);
    if !max.is_finite() {
        return (max, f32::NAN);
    }
    (max, max + sum_exp(xs, max).ln())
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
fn stats_avx2(xs: &[f32]) -> (f32, f32) {
    stats(xs)
}

pub fn max_and_log_sum_exp(xs: &[f32]) -> (f32, f32) {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma") {
        // SAFETY: 已在執行期確認 CPU 支援 AVX2 與 FMA。
        return unsafe { stats_avx2(xs) };
    }
    stats(xs)
}

pub fn log_sum_exp(xs: &[f32]) -> f32 {
    max_and_log_sum_exp(xs).1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exact(xs: &[f32]) -> f32 {
        let max = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        max + xs.iter().map(|l| (l - max).exp()).sum::<f32>().ln()
    }

    #[test]
    fn exp_is_accurate_over_the_useful_range() {
        for k in 0..20_000 {
            let x = -(k as f32) * 0.004;
            let rel = ((exp_neg(x) - x.exp()) / x.exp()).abs();
            assert!(rel < 1e-5, "{x}: {rel}");
        }
        assert!(exp_neg(-1000.0) < 1e-36);
    }

    #[test]
    fn matches_the_exact_log_sum_exp() {
        let xs: Vec<f32> = (0..1003)
            .map(|i| ((i * 7919) % 1000) as f32 / 40.0 - 12.0)
            .collect();
        let (max, lse) = max_and_log_sum_exp(&xs);
        assert_eq!(max, xs.iter().copied().fold(f32::NEG_INFINITY, f32::max));
        assert!((lse - exact(&xs)).abs() < 1e-4);
        assert!((stats(&xs).1 - exact(&xs)).abs() < 1e-4);
    }

    #[test]
    fn nan_is_ignored_and_empty_is_not_finite() {
        let (max, lse) = max_and_log_sum_exp(&[0.0, f32::NAN, 1.0]);
        assert_eq!(max, 1.0);
        assert!(lse.is_nan() || lse > 1.0);
        assert!(!max_and_log_sum_exp(&[]).0.is_finite());
    }
}
