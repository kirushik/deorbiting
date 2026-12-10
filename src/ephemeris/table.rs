use bevy::math::DVec2;
use std::fs::File;
use std::io::{Read, Result as IoResult};
use std::path::Path;
use wide::f64x4;

/// Binary ephemeris table file format constants.
const MAGIC: &[u8; 8] = b"DEOEPH1\0";
const VERSION: u32 = 1;
/// Bytes per sample: x, y, vx, vy as f64.
const SAMPLE_BYTES: usize = 4 * 8;

#[derive(Clone, Debug)]
pub struct EphemerisTable {
    pub body_id: u32,
    pub step_seconds: f64,
    pub start_t0: f64,
    pub samples: Vec<State2>,
}

#[derive(Clone, Copy, Debug)]
pub struct State2 {
    pub pos: DVec2,
    pub vel: DVec2,
}

#[derive(thiserror::Error, Debug)]
pub enum EphemerisTableError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid magic header")]
    BadMagic,

    #[error("unsupported ephemeris table version {0}")]
    UnsupportedVersion(u32),

    #[error("ephemeris table body id mismatch (expected {expected}, got {got})")]
    BodyIdMismatch { expected: u32, got: u32 },

    #[error("invalid ephemeris table: {0} samples, interpolation needs at least 2")]
    TooFewSamples(usize),

    #[error("ephemeris table header claims {claimed} samples, but the file holds {present}")]
    Truncated { claimed: usize, present: usize },

    #[error("invalid step size: {0} (must be positive)")]
    InvalidStepSize(f64),

    #[error("requested time {time} outside table range [{start}, {end}]")]
    OutOfRange { time: f64, start: f64, end: f64 },
}

/// SIMD Hermite position interpolation helper.
///
/// Computes interpolated position using cubic Hermite splines with SIMD acceleration.
/// Both endpoints (s0, s1) must be provided, along with the interpolation parameter s in [0, 1]
/// and the time step between samples.
///
/// This is the single source of truth for Hermite position interpolation,
/// used by both `sample()` and `sample_position()`.
#[inline]
fn hermite_interpolate_position(s0: &State2, s1: &State2, s: f64, step: f64) -> DVec2 {
    // Pack data into SIMD vectors: [p0.x, p0.y, p1.x, p1.y]
    let p = f64x4::new([s0.pos.x, s0.pos.y, s1.pos.x, s1.pos.y]);

    // Velocity tangents scaled by step: [m0.x, m0.y, m1.x, m1.y]
    let m = f64x4::new([
        s0.vel.x * step,
        s0.vel.y * step,
        s1.vel.x * step,
        s1.vel.y * step,
    ]);

    // Hermite basis functions (same for x and y)
    let s2 = s * s;
    let s3 = s2 * s;
    let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
    let h10 = s3 - 2.0 * s2 + s;
    let h01 = -2.0 * s3 + 3.0 * s2;
    let h11 = s3 - s2;

    // Basis coefficients: [h00, h00, h01, h01] for positions, [h10, h10, h11, h11] for tangents
    let h_pos = f64x4::new([h00, h00, h01, h01]);
    let h_tan = f64x4::new([h10, h10, h11, h11]);

    // Compute weighted sum
    let result = p * h_pos + m * h_tan;
    let r = result.to_array();

    DVec2::new(r[0] + r[2], r[1] + r[3])
}

/// SIMD Hermite velocity interpolation helper.
///
/// Computes interpolated velocity using the derivative of cubic Hermite splines.
/// Both endpoints (s0, s1) must be provided, along with the interpolation parameter s in [0, 1]
/// and the time step between samples.
#[inline]
fn hermite_interpolate_velocity(s0: &State2, s1: &State2, s: f64, step: f64) -> DVec2 {
    let p = f64x4::new([s0.pos.x, s0.pos.y, s1.pos.x, s1.pos.y]);
    let m = f64x4::new([
        s0.vel.x * step,
        s0.vel.y * step,
        s1.vel.x * step,
        s1.vel.y * step,
    ]);

    let s2 = s * s;
    let dh00 = 6.0 * s2 - 6.0 * s;
    let dh10 = 3.0 * s2 - 4.0 * s + 1.0;
    let dh01 = -6.0 * s2 + 6.0 * s;
    let dh11 = 3.0 * s2 - 2.0 * s;

    let dh_pos = f64x4::new([dh00, dh00, dh01, dh01]);
    let dh_tan = f64x4::new([dh10, dh10, dh11, dh11]);

    let dresult = p * dh_pos + m * dh_tan;
    let dr = dresult.to_array();
    DVec2::new((dr[0] + dr[2]) / step, (dr[1] + dr[3]) / step)
}

impl EphemerisTable {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, EphemerisTableError> {
        let mut f = File::open(path)?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        Self::from_bytes(&buf)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, EphemerisTableError> {
        let mut r = Cursor::new(bytes);

        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(EphemerisTableError::BadMagic);
        }

        let version = r.read_u32_le()?;
        if version != VERSION {
            return Err(EphemerisTableError::UnsupportedVersion(version));
        }

        let body_id = r.read_u32_le()?;
        let step_seconds = r.read_f64_le()?;
        let start_t0 = r.read_f64_le()?;
        let count = r.read_u32_le()? as usize;
        let _reserved = r.read_u32_le()?;

        // Validate step size to prevent division by zero
        if step_seconds <= 0.0 || !step_seconds.is_finite() {
            return Err(EphemerisTableError::InvalidStepSize(step_seconds));
        }

        if count < 2 {
            return Err(EphemerisTableError::TooFewSamples(count));
        }
        // Check before allocating: a corrupt count must not request gigabytes.
        let present = r.remaining() / SAMPLE_BYTES;
        if count > present {
            return Err(EphemerisTableError::Truncated {
                claimed: count,
                present,
            });
        }

        let mut samples = Vec::with_capacity(count);
        for _ in 0..count {
            let x = r.read_f64_le()?;
            let y = r.read_f64_le()?;
            let vx = r.read_f64_le()?;
            let vy = r.read_f64_le()?;
            samples.push(State2 {
                pos: DVec2::new(x, y),
                vel: DVec2::new(vx, vy),
            });
        }

        Ok(Self {
            body_id,
            step_seconds,
            start_t0,
            samples,
        })
    }

    pub fn start_time(&self) -> f64 {
        self.start_t0
    }

    pub fn end_time(&self) -> f64 {
        self.start_t0 + self.step_seconds * (self.samples.len() as f64 - 1.0)
    }

    /// Interpolate state at `t` using SIMD-accelerated cubic Hermite interpolation.
    ///
    /// Uses f64x4 to compute all 4 output components (pos.x, pos.y, vel.x, vel.y)
    /// in parallel, providing ~2x speedup over scalar implementation.
    ///
    /// Requires that the table includes both position and velocity for each sample.
    pub fn sample(&self, t: f64) -> Result<State2, EphemerisTableError> {
        let (i0, s) = self
            .get_sample_index(t)
            .ok_or_else(|| EphemerisTableError::OutOfRange {
                time: t,
                start: self.start_time(),
                end: self.end_time(),
            })?;

        let s0 = &self.samples[i0];
        let s1 = &self.samples[i0 + 1];
        let step = self.step_seconds;

        Ok(State2 {
            pos: hermite_interpolate_position(s0, s1, s, step),
            vel: hermite_interpolate_velocity(s0, s1, s, step),
        })
    }

    /// Get the sample index for a given time (for batched access).
    ///
    /// Returns (index, interpolation parameter s) where s is in [0, 1).
    #[inline]
    pub fn get_sample_index(&self, t: f64) -> Option<(usize, f64)> {
        let start = self.start_time();
        let end = self.end_time();
        if t < start || t > end {
            return None;
        }

        let u = (t - self.start_t0) / self.step_seconds;
        let mut i = u.floor() as isize;

        if i < 0 {
            i = 0;
        }
        if i as usize >= self.samples.len() - 1 {
            i = (self.samples.len() - 2) as isize;
        }

        let i0 = i as usize;
        let t0 = self.start_t0 + self.step_seconds * i0 as f64;
        let s = (t - t0) / self.step_seconds;

        Some((i0, s))
    }

    /// Sample position only (faster when velocity not needed).
    #[inline]
    pub fn sample_position(&self, t: f64) -> Result<DVec2, EphemerisTableError> {
        let (i0, s) = self
            .get_sample_index(t)
            .ok_or_else(|| EphemerisTableError::OutOfRange {
                time: t,
                start: self.start_time(),
                end: self.end_time(),
            })?;

        let s0 = &self.samples[i0];
        let s1 = &self.samples[i0 + 1];

        Ok(hermite_interpolate_position(s0, s1, s, self.step_seconds))
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.offset
    }

    fn read_exact(&mut self, out: &mut [u8]) -> IoResult<()> {
        let Some(src) = self.bytes.get(self.offset..self.offset + out.len()) else {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        };
        out.copy_from_slice(src);
        self.offset += out.len();
        Ok(())
    }

    fn read_u32_le(&mut self) -> IoResult<u32> {
        let mut b = [0u8; 4];
        self.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn read_f64_le(&mut self) -> IoResult<f64> {
        let mut b = [0u8; 8];
        self.read_exact(&mut b)?;
        Ok(f64::from_le_bytes(b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A well-formed table file: header, then `samples` states.
    fn table_bytes(count: u32, samples: usize) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(MAGIC);
        b.extend_from_slice(&VERSION.to_le_bytes());
        b.extend_from_slice(&3u32.to_le_bytes()); // body id
        b.extend_from_slice(&86_400.0f64.to_le_bytes()); // step
        b.extend_from_slice(&0.0f64.to_le_bytes()); // start
        b.extend_from_slice(&count.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes()); // reserved
        for i in 0..samples {
            for v in [i as f64 * 1e9, 0.0, 1e4, 0.0] {
                b.extend_from_slice(&v.to_le_bytes());
            }
        }
        b
    }

    #[test]
    fn well_formed_table_loads_and_samples() {
        let table = EphemerisTable::from_bytes(&table_bytes(2, 2)).unwrap();
        let mid = table.sample_position(43_200.0).unwrap();
        assert!(mid.x > 0.0 && mid.x < 1e9, "{mid:?}");
    }

    /// Regression: the reader sliced without a bounds check, so a short file
    /// panicked instead of returning an error.
    #[test]
    fn every_truncation_is_an_error_not_a_panic() {
        let full = table_bytes(2, 2);
        for len in 0..full.len() {
            assert!(
                EphemerisTable::from_bytes(&full[..len]).is_err(),
                "{len} of {} bytes should be rejected",
                full.len()
            );
        }
    }

    /// Regression: one sample loaded, then sampling computed `len - 2` and
    /// underflowed. Interpolation needs two.
    #[test]
    fn single_sample_table_is_rejected() {
        assert!(EphemerisTable::from_bytes(&table_bytes(1, 1)).is_err());
    }

    /// Regression: the sample count was trusted for `Vec::with_capacity`, so a
    /// corrupt header could request gigabytes before any read failed.
    #[test]
    fn sample_count_beyond_the_data_is_rejected() {
        // Rejected by the count check, before allocating: a later read past
        // the end would also be an error, so check which one.
        for claimed in [3, u32::MAX] {
            let err = EphemerisTable::from_bytes(&table_bytes(claimed, 2)).unwrap_err();
            assert!(
                matches!(
                    err,
                    EphemerisTableError::Truncated { claimed: c, present: 2 } if c == claimed as usize
                ),
                "claimed {claimed}: got {err:?}"
            );
        }
    }
}
