//! The adaptive methods of LHarc: `-lh1-` of version 1 and the short-lived
//! `-lh2-` of version 2.
//!
//! Both sides start with the same Huffman tree and adjust it after every symbol,
//! so that nothing but symbols has to be stored.
//!
//! `-lh1-` has a window of 4 KiB and 314 symbols: bytes, and copies of 3 to 60
//! bytes. The upper six bits of the distance have a fixed prefix code, the lower
//! six are stored as they are.
//!
//! `-lh2-` has a window of 8 KiB and 286 symbols. Symbol 285 is followed by eight
//! bits that extend the length. The upper seven bits of the distance come from a
//! second adaptive tree, which grows with the amount of data that can be referred
//! to.
//!
//! The tree is maintained as Gallager and Knuth describe it; the details that
//! decide about compatibility follow the ISC licensed decoder of Lhasa,
//! <https://github.com/fragglet/lhasa>, for `-lh1-`, and were found out by means
//! of test archives for `-lh2-`.

use std::io::{self, Read};

use super::{bits::BitReader, prefix::PrefixCode, truncated, window::Window};

/// Symbols of the largest tree.
const MAX_SYMBOLS: usize = 314;
const MAX_NODES: usize = 2 * MAX_SYMBOLS - 1;

/// When the root gets this heavy, all weights are halved.
const MAX_WEIGHT: u32 = 0x8000;

/// A Huffman tree that adapts to the symbols seen.
///
/// The nodes are ordered by falling weight, starting with the root. Siblings are
/// neighbours. Adding one to the weight of a node keeps that order if the node
/// first changes places with the first one of the same weight.
struct AdaptiveTree {
    weight: [u32; MAX_NODES],
    /// For inner nodes the child for a zero bit; the one for a one bit is in front
    /// of it. For leaves the inverted symbol, which is a negative number.
    child: [i16; MAX_NODES],
    parent: [u16; MAX_NODES],
    /// The node of each symbol.
    leaf: [u16; MAX_SYMBOLS],
    nodes: usize,
    /// Symbols since the start, or the weight of all leaves since the last halving.
    total: u32,
}

impl AdaptiveTree {
    /// A tree of symbols that are equally likely.
    fn new(symbols: usize) -> Self {
        let mut tree = AdaptiveTree {
            weight: [0; MAX_NODES],
            child: [0; MAX_NODES],
            parent: [0; MAX_NODES],
            leaf: [0; MAX_SYMBOLS],
            nodes: 2 * symbols - 1,
            total: symbols as u32,
        };
        for symbol in 0..symbols {
            tree.set_leaf(tree.nodes - 1 - symbol, symbol as i16, 1);
        }
        let mut child = tree.nodes - 1;
        for node in (0..symbols - 1).rev() {
            tree.join(node, child);
            child -= 2;
        }
        tree
    }

    fn set_leaf(&mut self, node: usize, symbol: i16, weight: u32) {
        self.weight[node] = weight;
        self.place(node, !symbol);
    }

    /// Put a leaf or subtree at a node and make it known there.
    fn place(&mut self, node: usize, child: i16) {
        self.child[node] = child;
        if child < 0 {
            self.leaf[!child as usize] = node as u16;
        } else {
            self.parent[child as usize] = node as u16;
            self.parent[child as usize - 1] = node as u16;
        }
    }

    /// Make `node` the parent of `child` and the node in front of it.
    fn join(&mut self, node: usize, child: usize) {
        self.weight[node] = self.weight[child] + self.weight[child - 1];
        self.place(node, child as i16);
    }

    fn decode<R: Read>(&mut self, input: &mut BitReader<R>) -> io::Result<usize> {
        // The weights add up to MAX_WEIGHT at most, so that no leaf of the tree is
        // deeper than 22: one refill is enough.
        input.refill()?;
        let mut next = self.child[0];
        while next >= 0 {
            next = self.child[next as usize - input.take(1) as usize];
        }
        let symbol = !next as usize;
        self.count(symbol);
        Ok(symbol)
    }

    fn count(&mut self, symbol: usize) {
        if self.total == MAX_WEIGHT {
            self.halve();
        }
        self.total += 1;
        let mut node = usize::from(self.leaf[symbol]);
        while node != 0 {
            let weight = self.weight[node];
            // The first one with the same weight, but never the root.
            let first = 1 + self.weight[1..node].partition_point(|&w| w > weight);
            if first != node {
                let (a, b) = (self.child[first], self.child[node]);
                self.place(first, b);
                self.place(node, a);
            }
            self.weight[first] += 1;
            node = usize::from(self.parent[first]);
        }
        // A root without children keeps its weight.
        if self.nodes > 1 {
            self.weight[0] += 1;
        }
    }

    /// Halve the weights of all symbols and build the tree anew.
    fn halve(&mut self) {
        let mut leaves: Vec<(i16, u32)> = (0..self.nodes)
            .filter(|&node| self.child[node] < 0)
            .map(|node| (!self.child[node], self.weight[node].div_ceil(2)))
            .collect();
        self.total = leaves.iter().map(|&(_, weight)| weight).sum();
        // Fill the places from the lightest to the heaviest. As soon as two nodes
        // are there they can be joined; the leaves that are not heavier than the
        // two together come first.
        let mut free = self.nodes;
        let mut child = self.nodes - 1;
        while free > 0 {
            while free >= child
                && let Some((symbol, weight)) = leaves.pop()
            {
                free -= 1;
                self.set_leaf(free, symbol, weight);
            }
            if free == 0 {
                break;
            }
            let joined = self.weight[child] + self.weight[child - 1];
            while let Some((symbol, weight)) = leaves.pop_if(|&mut (_, weight)| weight <= joined) {
                free -= 1;
                self.set_leaf(free, symbol, weight);
            }
            free -= 1;
            self.join(free, child);
            child -= 2;
        }
    }

    /// Add a symbol by splitting the lightest leaf, and count it once.
    fn grow(&mut self, symbol: usize) {
        let split = self.nodes - 1;
        let weight = self.weight[split];
        self.weight[self.nodes] = weight;
        self.place(self.nodes, self.child[split]);
        self.set_leaf(self.nodes + 1, symbol as i16, 0);
        self.place(split, self.nodes as i16 + 1);
        self.nodes += 2;
        self.count(symbol);
    }
}

/// `-lh1-`
pub(super) struct Lh1 {
    symbols: AdaptiveTree,
    /// For the upper six bits of a distance.
    distance: PrefixCode,
}

impl Lh1 {
    pub const WINDOW: usize = 4096;

    pub fn new() -> Self {
        let mut lengths = Vec::with_capacity(64);
        for (length, count) in [(3, 1), (4, 3), (5, 8), (6, 12), (7, 24), (8, 16)] {
            lengths.extend(std::iter::repeat_n(length, count));
        }
        let mut distance = PrefixCode::new();
        // These lengths form a complete code.
        let built = distance.build(&lengths, 8);
        debug_assert!(built.is_ok());
        Lh1 {
            symbols: AdaptiveTree::new(314),
            distance,
        }
    }

    pub fn run<R: Read>(
        &mut self,
        input: &mut BitReader<R>,
        window: &mut Window,
    ) -> io::Result<()> {
        while !window.is_full() {
            let symbol = self.symbols.decode(input)?;
            if symbol < 256 {
                if input.is_exhausted() {
                    return Err(truncated());
                }
                window.push(symbol as u8);
                continue;
            }
            input.refill()?;
            let upper = self.distance.decode(input)?;
            let distance = upper << 6 | input.take(6) as usize;
            if input.is_exhausted() {
                return Err(truncated());
            }
            window.copy(distance + 1, symbol - 253);
        }
        Ok(())
    }
}

/// `-lh2-`
pub(super) struct Lh2 {
    symbols: AdaptiveTree,
    distance: AdaptiveTree,
    /// The distance tree has the symbols for all distances below this.
    reach: u64,
}

impl Lh2 {
    pub const WINDOW: usize = 8192;

    pub fn new() -> Self {
        Lh2 {
            symbols: AdaptiveTree::new(286),
            // The weight of this first leaf only counts once there are others.
            distance: AdaptiveTree {
                total: 0,
                ..AdaptiveTree::new(1)
            },
            reach: 64,
        }
    }

    pub fn run<R: Read>(
        &mut self,
        input: &mut BitReader<R>,
        window: &mut Window,
    ) -> io::Result<()> {
        while !window.is_full() {
            let mut symbol = self.symbols.decode(input)?;
            if symbol < 256 {
                if input.is_exhausted() {
                    return Err(truncated());
                }
                window.push(symbol as u8);
                continue;
            }
            if symbol == 285 {
                symbol += input.bits(8)? as usize;
            }
            while self.reach < Self::WINDOW as u64 && self.reach < window.produced() {
                self.distance.grow((self.reach >> 6) as usize);
                self.reach += 64;
            }
            let upper = self.distance.decode(input)?;
            let distance = upper << 6 | input.bits(6)? as usize;
            if input.is_exhausted() {
                return Err(truncated());
            }
            window.copy(distance + 1, symbol - 253);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::testing::Rng;

    use super::*;

    /// Check everything the decoder relies on.
    fn validate(tree: &AdaptiveTree) {
        let nodes = tree.nodes;
        assert!(tree.weight[1..nodes].is_sorted_by(|a, b| a >= b));
        for node in 0..nodes {
            let child = tree.child[node];
            if child < 0 {
                assert_eq!(usize::from(tree.leaf[!child as usize]), node);
            } else {
                let child = child as usize;
                assert!(child > node && child < nodes);
                assert_eq!(usize::from(tree.parent[child]), node);
                assert_eq!(usize::from(tree.parent[child - 1]), node);
                assert_eq!(
                    tree.weight[node],
                    tree.weight[child] + tree.weight[child - 1]
                );
            }
        }
    }

    #[test]
    fn tree_stays_consistent_when_weights_are_halved() {
        let mut rng = Rng(3);
        let mut tree = AdaptiveTree::new(314);
        validate(&tree);
        for round in 0..80_000 {
            // Squaring makes some symbols much more frequent than others.
            let symbol = rng.below(314) * rng.below(314) / 314;
            tree.count(symbol);
            if round % 4096 == 0 {
                validate(&tree);
            }
        }
        validate(&tree);
        assert!(tree.weight[0] < MAX_WEIGHT);
    }

    #[test]
    fn growing_tree_stays_consistent() {
        let mut rng = Rng(4);
        let mut tree = AdaptiveTree {
            total: 0,
            ..AdaptiveTree::new(1)
        };
        tree.count(0);
        assert_eq!(tree.weight[0], 1);
        for symbol in 1..128 {
            tree.grow(symbol);
            validate(&tree);
            for _ in 0..rng.below(600) {
                tree.count(rng.below(symbol + 1));
            }
            validate(&tree);
        }
        for _ in 0..70_000 {
            tree.count(rng.below(128));
        }
        validate(&tree);
    }
}
