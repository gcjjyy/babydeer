//! Sound: each sample is predicted from the ones before, and the errors get Huffman
//! codes.
//!
//! The samples are bytes. They belong in turn to one, two or three channels, which have
//! separate predictions. Sound with 16 bits has a channel for the lower and one for the
//! higher bytes. Every channel has three codes, for errors after an error, after larger
//! ones, and after a run of samples without an error.
//!
//! | symbol     | meaning                                          |
//! |------------|--------------------------------------------------|
//! | 0 to 31    | this sample and the next (symbol) have no error (not after a run) |
//! | 32 to 287  | error + 32 (after a run: 0 to 255 without the 32) |
//! | 288        | another mode follows                             |
//!
//! Errors are numbered 0, -1, 1, -2, 2 and so on.
//!
//! Ported from acefile, see the notice in [`super`]. The method of prediction is similar
//! to that of RAR 2.

use std::io::{self, Read};

use super::{Record, check_end, tree::Tree, window::Window};
use crate::lzh::BitReader;

const MAX_BITS: u32 = 10;
/// The highest symbol, one more than has a meaning.
const SYMBOLS: usize = 289;
const RUNS: i32 = 32;
const RECORD: usize = 288;

/// The channels of four samples each, for each kind of sound.
const CHANNELS: [[usize; 4]; 4] = [[0, 0, 0, 0], [0, 1, 0, 1], [0, 1, 0, 2], [1, 0, 2, 0]];

pub(super) struct Sound {
    kind: usize,
    channels: Vec<Channel>,
    /// Number of the next sample.
    index: usize,
    codes: Codes,
}

impl Sound {
    /// `kind` is the number of the mode minus that of the first one for sound.
    pub fn new(kind: usize) -> Self {
        let count = 1 + CHANNELS[kind].into_iter().max().unwrap_or(0);
        Sound {
            kind,
            channels: vec![Channel::default(); count],
            index: 0,
            codes: Codes {
                trees: (0..3 * count).map(|_| Tree::new()).collect(),
                left: 0,
            },
        }
    }

    pub fn kind(&self) -> usize {
        self.kind
    }

    /// Begin a new block with the first channel.
    pub fn restart(&mut self) {
        self.index = 0;
    }

    /// Unpack until the window has reached `goal` or another mode is announced.
    pub fn run<R: Read>(
        &mut self,
        input: &mut BitReader<R>,
        window: &mut Window,
        goal: usize,
    ) -> io::Result<Option<Record>> {
        while window.position() < goal {
            let number = CHANNELS[self.kind][self.index & 3];
            self.index += 1;
            let channel = &mut self.channels[number];
            let Some(error) = channel.next_error(number, &mut self.codes, input)? else {
                return Record::read(input).map(Some);
            };
            window.push(channel.next_sample(error));
        }
        Ok(None)
    }
}

/// The codes of all channels, which are replaced together.
struct Codes {
    trees: Vec<Tree>,
    /// Symbols until the next codes.
    left: u32,
}

impl Codes {
    fn symbol<R: Read>(&mut self, number: usize, input: &mut BitReader<R>) -> io::Result<usize> {
        if self.left == 0 {
            for tree in &mut self.trees {
                *tree = Tree::read(input, MAX_BITS, SYMBOLS)?;
            }
            self.left = input.bits(15)?;
        }
        self.left = self.left.wrapping_sub(1);
        input.refill()?;
        let symbol = self.trees[number].decode(input)?;
        check_end(input)?;
        Ok(symbol)
    }
}

/// What the next symbol of a channel means.
#[derive(Debug, Clone, Copy, Default)]
enum Expected {
    /// A run or an error.
    #[default]
    Any,
    /// An error, because a run has just ended.
    Error,
    /// None yet: there are as many samples without an error, plus one.
    Run(usize),
}

#[derive(Debug, Clone, Default)]
struct Channel {
    expected: Expected,
    /// An average of the last errors.
    average: i32,
    last: i32,
    /// The latest differences between samples, and differences of them.
    history: [i32; 4],
    weights: [i32; 4],
    /// Sums of the errors there would have been: for each weight if it was one lower or
    /// higher, and as it is.
    errors: [i32; 9],
    /// How good predictions are, with and without the history.
    costs: [i32; 2],
    old_costs: [i32; 2],
    count: u32,
}

impl Channel {
    /// The error of the next sample, or `None` if a record follows.
    fn next_error<R: Read>(
        &mut self,
        number: usize,
        codes: &mut Codes,
        input: &mut BitReader<R>,
    ) -> io::Result<Option<i32>> {
        let mut symbol = |code: usize| codes.symbol(3 * number + code, input);
        let error = match self.expected {
            Expected::Any => {
                let symbol = symbol(usize::from(self.average > 40))?;
                if symbol == RECORD {
                    return Ok(None);
                }
                match symbol as i32 - RUNS {
                    error @ 0.. => {
                        self.average = ((self.average * 7) >> 3) + error;
                        error
                    }
                    _ => {
                        self.go_on(symbol);
                        0
                    }
                }
            }
            Expected::Error => {
                let symbol = symbol(2)?;
                if symbol == RECORD {
                    return Ok(None);
                }
                self.expected = Expected::Any;
                symbol as i32
            }
            Expected::Run(left) => {
                self.go_on(left);
                0
            }
        };
        let half = error >> 1;
        Ok(Some(if error & 1 == 0 { half } else { 255 - half }))
    }

    fn go_on(&mut self, left: usize) {
        self.expected = match left.checked_sub(1) {
            Some(left) => Expected::Run(left),
            None => Expected::Error,
        };
    }

    fn predict(&self) -> i32 {
        let pairs = self.weights.iter().zip(&self.history);
        let sum: i32 = pairs.map(|(weight, value)| weight * value).sum();
        (8 * self.last + sum) >> 3
    }

    fn next_sample(&mut self, error: i32) -> u8 {
        let signed = |value: i32| i32::from(value as i8);
        /// The number of bits of a difference.
        fn cost(difference: i32) -> i32 {
            let size = (difference as i8).unsigned_abs();
            (8 - size.leading_zeros()) as i32
        }

        let predicted = self.predict();
        let base = if self.costs[0] > self.costs[1] {
            self.last
        } else {
            predicted
        };
        let sample = signed(error + base);

        self.count = self.count.wrapping_add(1);
        let difference = signed(predicted - sample);
        self.costs[0] += cost(difference);
        self.costs[1] += cost(self.last - sample);
        let difference = difference * 8;
        for (sums, value) in self
            .errors
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(self.history)
        {
            sums[0] += (difference - value).abs();
            sums[1] += (difference + value).abs();
        }
        self.errors[8] += difference.abs();

        if self.count.is_multiple_of(32) {
            self.adapt();
            if self.count.is_multiple_of(256) {
                for (cost, old) in self.costs.iter_mut().zip(&mut self.old_costs) {
                    *cost -= *old;
                    *old = *cost;
                }
            }
        }
        let change = signed(sample - self.last);
        self.last = sample;
        let [first, second, third, _] = self.history;
        self.history = [change, change - first, second, third];
        sample as u8
    }

    /// Change the weight that would have made the predictions better.
    fn adapt(&mut self) {
        let errors = std::mem::take(&mut self.errors);
        // The first of several equal ones, but no change only if it is really better.
        let best = (0..9).min_by_key(|&i| errors[i]).unwrap_or(8);
        if let Some(weight) = self.weights.get_mut(best / 2) {
            if best % 2 == 0 {
                if *weight >= -16 {
                    *weight -= 1;
                }
            } else if *weight <= 16 {
                *weight += 1;
            }
        }
    }
}
