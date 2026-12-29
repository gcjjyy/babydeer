//! Inverse prediction, ported from David Bryant's
//! [WavPack 5.9.0](https://github.com/dbry/WavPack/tree/5803634a030e2a11dba602ba057b89cc34486c67/src),
//! decorr_utils.c and unpack.c, BSD-3-Clause.

use babydeer_core::Result;

use super::{Fields, damaged, words::expand};

/// One predictor for each channel. Terms 1..8 use a delay line; 17 and 18
/// extrapolate from the last two samples. Negative terms predict from the
/// other channel.
#[derive(Default)]
struct Predictor {
    weight: i32,
    history: [i32; 8],
}

impl Predictor {
    fn weight(&mut self, packed: u8) {
        let value = i32::from(packed as i8) * 8;
        self.weight = value + ((value + 64) >> 7).max(0);
    }

    fn restore(&mut self, residual: i32, predicted: i32, delta: i32, clip: bool) -> i32 {
        let adjustment = (i64::from(self.weight) * i64::from(predicted) + 512) >> 10;
        if predicted != 0 && residual != 0 {
            // At most 131072 frames per block, and delta is at most seven.
            self.weight += if (predicted ^ residual) < 0 {
                -delta
            } else {
                delta
            };
            if clip {
                self.weight = self.weight.clamp(-1024, 1024);
            }
        }
        residual.wrapping_add(adjustment as i32)
    }

    fn same_channel(&mut self, residual: i32, term: i8, delta: i32, position: usize) -> i32 {
        if term > 8 {
            let last = self.history[0];
            let diff = last.wrapping_sub(self.history[1]);
            let predicted = last.wrapping_add(if term == 17 { diff } else { diff >> 1 });
            let value = self.restore(residual, predicted, delta, false);
            self.history[1] = last;
            self.history[0] = value;
            value
        } else {
            let predicted = self.history[position & 7];
            let value = self.restore(residual, predicted, delta, false);
            self.history[(position + term as usize) & 7] = value;
            value
        }
    }
}

pub(super) struct Pass {
    term: i8,
    delta: i32,
    left: Predictor,
    right: Predictor,
}

impl Pass {
    pub fn read(terms: &[u8], weights: &[u8], samples: &[u8], mono: bool) -> Result<Vec<Self>> {
        if terms.len() > 16 || !mono && !weights.len().is_multiple_of(2) {
            return Err(damaged());
        }
        let mut weights = Fields(weights);
        let mut samples = Fields(samples);
        let mut passes = Vec::new();
        for &code in terms {
            let term = (code & 31) as i8 - 5;
            if !matches!(term,-3..=-1 | 1..=8 | 17 | 18) || (mono && term < 0) {
                return Err(damaged());
            }
            let mut left = Predictor::default();
            let mut right = Predictor::default();
            if let Some(weight) = weights.u8() {
                left.weight(weight);
                if !mono {
                    right.weight(weights.u8().ok_or_else(damaged)?);
                }
            }
            if !samples.0.is_empty() {
                let mut value = || -> Result<i32> {
                    let log = samples.u16().ok_or_else(damaged)? as i16;
                    let n = expand(log.unsigned_abs())? as i32;
                    Ok(if log < 0 { n.wrapping_neg() } else { n })
                };
                if term > 8 {
                    left.history[0] = value()?;
                    left.history[1] = value()?;
                    if !mono {
                        right.history[0] = value()?;
                        right.history[1] = value()?;
                    }
                } else {
                    let count = term.max(1) as usize;
                    for (a, b) in left.history.iter_mut().zip(&mut right.history).take(count) {
                        *a = value()?;
                        if !mono {
                            *b = value()?;
                        }
                    }
                }
            }
            passes.push(Self {
                term,
                delta: i32::from(code >> 5),
                left,
                right,
            });
        }
        if !weights.0.is_empty() || !samples.0.is_empty() {
            return Err(damaged());
        }
        passes.reverse();
        Ok(passes)
    }

    pub fn undo(&mut self, [a, b]: [i32; 2], frame: usize, mono: bool) -> [i32; 2] {
        let (left, right) = (&mut self.left, &mut self.right);
        match self.term {
            -1 => {
                let a = left.restore(a, left.history[0], self.delta, true);
                let b = right.restore(b, a, self.delta, true);
                left.history[0] = b;
                [a, b]
            }
            -2 => {
                let b = right.restore(b, right.history[0], self.delta, true);
                let a = left.restore(a, b, self.delta, true);
                right.history[0] = a;
                [a, b]
            }
            -3 => {
                let a = left.restore(a, left.history[0], self.delta, true);
                let b = right.restore(b, right.history[0], self.delta, true);
                left.history[0] = b;
                right.history[0] = a;
                [a, b]
            }
            _ => [
                left.same_channel(a, self.term, self.delta, frame),
                if mono {
                    0
                } else {
                    right.same_channel(b, self.term, self.delta, frame)
                },
            ],
        }
    }
}
