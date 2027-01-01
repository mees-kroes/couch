use std::f32::consts::PI;

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Complex32 {
    pub real: f32,
    pub imag: f32,
}

impl Complex32 {
    #[inline]
    pub(crate) const fn new(real: f32, imag: f32) -> Self {
        Self { real, imag }
    }

    #[inline]
    pub(crate) fn conj(self) -> Self {
        Self {
            real: self.real,
            imag: -self.imag,
        }
    }

    #[inline]
    pub(crate) fn mul(self, other: Self) -> Self {
        Self {
            real: self.real * other.real - self.imag * other.imag,
            imag: self.real * other.imag + self.imag * other.real,
        }
    }

    #[inline]
    pub(crate) fn add(self, other: Self) -> Self {
        Self {
            real: self.real + other.real,
            imag: self.imag + other.imag,
        }
    }

    #[inline]
    pub(crate) fn sub(self, other: Self) -> Self {
        Self {
            real: self.real - other.real,
            imag: self.imag - other.imag,
        }
    }
}

/// Reusable power-of-two radix-2 FFT plan with precomputed bit-reversal indices and twiddle tables.
pub(crate) struct FftPlan {
    size: usize,
    bit_rev: Vec<usize>,
    /// Stage twiddles for forward FFT (`exp(-2*pi*i*k/len)`). Inverse uses conjugate.
    twiddles_fwd: Vec<Vec<Complex32>>,
}

impl FftPlan {
    pub(crate) fn new(size: usize) -> Self {
        let size = size.max(2).next_power_of_two();
        let bits = size.trailing_zeros();
        let mut bit_rev = Vec::with_capacity(size);
        for i in 0..size {
            bit_rev.push(i.reverse_bits() >> (usize::BITS - bits));
        }

        let mut twiddles_fwd = Vec::new();
        let mut len = 2_usize;
        while len <= size {
            let half = len >> 1;
            let step = -2.0 * PI / (len as f32);
            let mut stage = Vec::with_capacity(half);
            for pos in 0..half {
                let angle = step * (pos as f32);
                stage.push(Complex32::new(angle.cos(), angle.sin()));
            }
            twiddles_fwd.push(stage);
            len <<= 1;
        }

        Self {
            size,
            bit_rev,
            twiddles_fwd,
        }
    }

    pub(crate) const fn len(&self) -> usize {
        self.size
    }

    pub(crate) fn fft_in_place(&self, buf: &mut [Complex32], inverse: bool) {
        let size = self.size;
        if buf.len() != size {
            return;
        }

        for (i, &j) in self.bit_rev.iter().enumerate() {
            if i < j {
                buf.swap(i, j);
            }
        }

        let mut len = 2_usize;
        for stage in &self.twiddles_fwd {
            let half = len >> 1;
            if inverse {
                for chunk in buf.chunks_exact_mut(len) {
                    let (left, right) = chunk.split_at_mut(half);
                    for ((lhs, rhs), &twiddle) in left.iter_mut().zip(right.iter_mut()).zip(stage) {
                        let first = *lhs;
                        let second = rhs.mul(twiddle.conj());
                        *lhs = first.add(second);
                        *rhs = first.sub(second);
                    }
                }
            } else {
                for chunk in buf.chunks_exact_mut(len) {
                    let (left, right) = chunk.split_at_mut(half);
                    for ((lhs, rhs), &twiddle) in left.iter_mut().zip(right.iter_mut()).zip(stage) {
                        let first = *lhs;
                        let second = rhs.mul(twiddle);
                        *lhs = first.add(second);
                        *rhs = first.sub(second);
                    }
                }
            }
            len <<= 1;
        }

        if inverse {
            let inv_size = 1.0 / (size as f32);
            for slot in buf.iter_mut() {
                slot.real *= inv_size;
                slot.imag *= inv_size;
            }
        }
    }

    pub(crate) fn fft_real(&self, signal: &[f32]) -> Vec<Complex32> {
        let mut buf = vec![Complex32::default(); self.size];
        let copy_len = signal.len().min(self.size);
        for (dst, &src) in buf.iter_mut().take(copy_len).zip(signal.iter()) {
            dst.real = src;
        }
        self.fft_in_place(&mut buf, false);
        buf
    }

    /// Compute circular cross-correlation `IFFT(left * conj(right))` into reusable `scratch`.
    pub(crate) fn correlate_into(
        &self,
        left: &[Complex32],
        right: &[Complex32],
        scratch: &mut [Complex32],
    ) {
        for (out, (&lhs, &rhs)) in scratch.iter_mut().zip(left.iter().zip(right.iter())) {
            *out = lhs.mul(rhs.conj());
        }
        self.fft_in_place(scratch, true);
    }
}

/// Extract real correlation value for signed integer lag `lag` (in `-(size/2)..(size/2)`).
#[inline]
pub(crate) fn corr_at_lag(corr: &[Complex32], lag: isize) -> f64 {
    let Ok(len_signed) = isize::try_from(corr.len()) else {
        return 0.0;
    };
    if len_signed == 0 {
        return 0.0;
    }
    let idx = lag.rem_euclid(len_signed).cast_unsigned();
    corr.get(idx).map_or(0.0, |entry| f64::from(entry.real))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_correlation_finds_positive_and_negative_lags() {
        let plan = FftPlan::new(64);
        let mut first = vec![0.0_f32; 64];
        let mut second = vec![0.0_f32; 64];
        second[10] = 1.0;
        second[11] = 2.0;
        first[17] = 1.0;
        first[18] = 2.0;

        let fft_first = plan.fft_real(&first);
        let fft_second = plan.fft_real(&second);
        let mut scratch = vec![Complex32::default(); 64];
        plan.correlate_into(&fft_first, &fft_second, &mut scratch);
        assert!((corr_at_lag(&scratch, 7) - 5.0).abs() < 1e-4);
        assert!(corr_at_lag(&scratch, -7).abs() < 1e-4);

        plan.correlate_into(&fft_second, &fft_first, &mut scratch);
        assert!((corr_at_lag(&scratch, -7) - 5.0).abs() < 1e-4);
    }
}
