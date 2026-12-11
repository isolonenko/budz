//! Streaming linear resampler. Good enough for speech; keeps phase across calls.

pub struct Resampler {
    step: f64,
    pos: f64,
    last: f32,
}

impl Resampler {
    pub fn new(from_hz: u32, to_hz: u32) -> Self {
        Self {
            step: from_hz as f64 / to_hz as f64,
            pos: 0.0,
            last: 0.0,
        }
    }

    pub fn is_identity(&self) -> bool {
        (self.step - 1.0).abs() < f64::EPSILON
    }

    /// Resamples `input`, appending to `out`.
    ///
    /// Works on the virtual signal `s[0] = last sample of the previous call,
    /// s[k + 1] = input[k]`, so interpolation is continuous across calls.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.is_identity() {
            out.extend_from_slice(input);
            return;
        }
        let n = input.len();
        if n == 0 {
            return;
        }
        let last = self.last;
        let s = |k: usize| if k == 0 { last } else { input[k - 1] };
        while self.pos + 1.0 <= n as f64 {
            let i = self.pos.floor() as usize;
            let f = (self.pos - i as f64) as f32;
            out.push(s(i) + (s(i + 1) - s(i)) * f);
            self.pos += self.step;
        }
        self.pos -= n as f64;
        self.last = input[n - 1];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_ratio_holds_over_many_calls() {
        let mut r = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        for _ in 0..100 {
            r.process(&[0.5; 441], &mut out);
        }
        let expected = 44_100.0 * (48_000.0 / 44_100.0);
        assert!((out.len() as f64 - expected).abs() < 3.0, "{}", out.len());
        assert!(out.iter().skip(2).all(|s| (s - 0.5).abs() < 1e-6));
    }

    #[test]
    fn downsample_ratio() {
        let mut r = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        r.process(&vec![0.0; 4800], &mut out);
        assert!((out.len() as i64 - 1600).abs() <= 1);
    }
}
