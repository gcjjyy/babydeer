//! Sorting all suffixes of a block.
//!
//! The algorithm is SA-IS by Nong, Zhang and Chan ("Linear Suffix Array
//! Construction by Almost Pure Induced-Sorting", 2009). A suffix is of type S if
//! it is less than the one starting at the next byte, else of type L. Once the
//! leftmost suffixes of every run of type S are in order, two passes over the
//! array put all others in place, because each is one byte plus a suffix that
//! comes before (L) or behind (S) it. The leftmost ones are sorted by first
//! sorting just the pieces between them in the same way, then giving equal
//! pieces the same number and applying the algorithm to the text of numbers.
//!
//! The type of a suffix is kept in the sign of its entry, an idea of sais-lite by
//! Yuta Mori (MIT licence, <https://sites.google.com/site/yuta256/sais>), whose
//! structure this follows.

/// A byte of the text, or the number of a piece.
trait Symbol: Copy + Ord {
    fn index(self) -> usize;
}

impl Symbol for u8 {
    fn index(self) -> usize {
        self.into()
    }
}

impl Symbol for i32 {
    fn index(self) -> usize {
        self as usize
    }
}

/// The starts of all suffixes of `text` in ascending order. The end of the text
/// is less than any byte. Works for up to 2 GiB.
pub fn sort_suffixes(text: &[u8]) -> Vec<u32> {
    let mut order = vec![0; text.len()];
    sort(text, &mut order, 256);
    order.into_iter().map(|start: i32| start as u32).collect()
}

fn sort<T: Symbol>(text: &[T], order: &mut [i32], symbols: usize) {
    let len = text.len();
    if len < 2 {
        order.fill(0);
        return;
    }
    let mut places = vec![0; symbols];

    // Sort the pieces by putting the leftmost suffixes at the ends of the
    // ranges of their first symbol in any order.
    order.fill(0);
    range_ends(text, &mut places);
    leftmost(text, |start| {
        let place = &mut places[text[start].index()];
        *place -= 1;
        order[*place as usize] = start as i32;
    });
    induce(text, order, &mut places);

    // Move the leftmost ones to the front. They are never next to each other, so
    // in the other half there is a slot for each at half its position.
    let mut count = 0;
    for i in 0..len {
        let start = order[i] as usize;
        if start == 0 || text[start - 1] <= text[start] {
            continue;
        }
        let differs = text[start..].iter().find(|&&symbol| symbol != text[start]);
        if differs.is_some_and(|&symbol| symbol > text[start]) {
            order[count] = start as i32;
            count += 1;
        }
    }
    let (sorted, slots) = order.split_at_mut(count);
    slots.fill(0);
    let mut end = len;
    leftmost(text, |start| {
        slots[start / 2] = (end - start) as i32;
        end = start;
    });

    // Number the pieces. The one at the end of the text is less than others that
    // begin like it, and therefore different.
    let mut names = 0;
    let mut previous = len..len;
    for &start in &*sorted {
        let start = start as usize;
        let slot = &mut slots[start / 2];
        let piece = start..start + *slot as usize;
        if previous.end == len || text[piece.clone()] != text[previous.clone()] {
            names += 1;
            previous = piece;
        }
        *slot = names;
    }

    if (names as usize) < count {
        // Collect the numbers in the order of the text at the end of the array.
        let mut at = slots.len();
        for i in (0..slots.len()).rev() {
            if slots[i] != 0 {
                at -= 1;
                slots[at] = slots[i] - 1;
            }
        }
        let (_, numbers) = slots.split_at_mut(at);
        sort(numbers, sorted, names as usize);
        let mut left = numbers.len();
        leftmost(text, |start| {
            left -= 1;
            numbers[left] = start as i32;
        });
        for entry in sorted {
            *entry = numbers[*entry as usize];
        }
    }

    // Now they are in the right order, and so will be all others.
    order[count..].fill(0);
    range_ends(text, &mut places);
    for i in (0..count).rev() {
        let start = std::mem::take(&mut order[i]);
        let place = &mut places[text[start as usize].index()];
        *place -= 1;
        order[*place as usize] = start;
    }
    induce(text, order, &mut places);
}

/// Call `found` for the leftmost suffix of each run of type S, last one first,
/// except for the one at the very start.
fn leftmost<T: Symbol>(text: &[T], mut found: impl FnMut(usize)) {
    let Some((&last, rest)) = text.split_last() else {
        return;
    };
    let mut next = last;
    let mut is_s = false;
    for (i, &symbol) in rest.iter().enumerate().rev() {
        if symbol < next || is_s && symbol == next {
            is_s = true;
        } else if is_s {
            found(i + 1);
            is_s = false;
        }
        next = symbol;
    }
}

/// Where the suffixes starting with each symbol end.
fn range_ends<T: Symbol>(text: &[T], places: &mut [i32]) {
    places.fill(0);
    for &symbol in text {
        places[symbol.index()] += 1;
    }
    let mut sum = 0;
    for place in places {
        sum += *place;
        *place = sum;
    }
}

fn range_starts<T: Symbol>(text: &[T], places: &mut [i32]) {
    range_ends(text, places);
    places.rotate_right(1);
    places[0] = 0;
}

/// Put all suffixes in place, given the leftmost ones of type S at the ends of
/// the ranges of their first symbol. Entries are inverted (and thus negative)
/// if the suffix one symbol longer belongs to the other type.
fn induce<T: Symbol>(text: &[T], order: &mut [i32], places: &mut [i32]) {
    let len = text.len();
    range_starts(text, places);
    let mut symbol = text[len - 1];
    let mut place = places[symbol.index()] as usize;
    let last = (len - 1) as i32;
    order[place] = if text[len - 2] < symbol { !last } else { last };
    place += 1;
    for i in 0..len {
        let start = order[i];
        order[i] = !start;
        if start > 0 {
            let start = start as usize - 1;
            if text[start] != symbol {
                places[symbol.index()] = place as i32;
                symbol = text[start];
                place = places[symbol.index()] as usize;
            }
            let other = start > 0 && text[start - 1] < symbol;
            order[place] = if other { !(start as i32) } else { start as i32 };
            place += 1;
        }
    }

    range_ends(text, places);
    let mut place = places[symbol.index()] as usize;
    for i in (0..len).rev() {
        let start = order[i];
        if start > 0 {
            let start = start as usize - 1;
            if text[start] != symbol {
                places[symbol.index()] = place as i32;
                symbol = text[start];
                place = places[symbol.index()] as usize;
            }
            let other = start == 0 || text[start - 1] > symbol;
            place -= 1;
            order[place] = if other { !(start as i32) } else { start as i32 };
        } else {
            order[i] = !start;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use babydeer_core::testing::Rng;

    fn check(text: &[u8]) {
        let mut expected: Vec<u32> = (0..text.len() as u32).collect();
        expected.sort_by_key(|&start| &text[start as usize..]);
        assert_eq!(sort_suffixes(text), expected, "{text:?}");
    }

    #[test]
    fn suffixes_are_in_order() {
        for text in ["", "a", "ab", "ba", "banana", "mississippi", "aaaaaaaa"] {
            check(text.as_bytes());
        }
        let mut rng = Rng(1);
        for round in 0..300 {
            // Few different symbols make for deep recursion.
            let symbols = 1 + round % 5;
            let len = rng.below(200);
            let text: Vec<u8> = (0..len).map(|_| rng.below(symbols) as u8 * 63).collect();
            check(&text);
        }
        check(&rng.text(3000));
        check(&rng.bytes(3000));
        check(&b"abc".repeat(1000));
    }
}
