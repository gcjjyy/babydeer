//! Bounds-checked access to the fields of a header.

use babydeer_core::{Error, Result};

/// The unread rest of a header.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Fields(data)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn rest(&self) -> &'a [u8] {
        self.0
    }

    pub fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (head, tail) = self
            .0
            .split_at_checked(len)
            .ok_or_else(|| Error::corrupt("a header is shorter than its fields"))?;
        self.0 = tail;
        Ok(head)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(u8::from_le_bytes(self.array()?))
    }

    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    /// A number in groups of seven bits, the lowest ones first; the top bit of a
    /// byte says that another one follows.
    pub fn vint(&mut self) -> Result<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.u8()?;
            let bits = u64::from(byte & 0x7f);
            if bits.leading_zeros() < shift {
                break;
            }
            value |= bits << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(Error::corrupt("a number in a header is too large"))
    }

    /// A [`vint`](Self::vint) followed by that many bytes.
    pub fn counted(&mut self) -> Result<&'a [u8]> {
        let len = usize::try_from(self.vint()?)
            .map_err(|_| Error::corrupt("a header is shorter than its fields"))?;
        self.take(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_length_numbers() {
        let vint = |bytes: &[u8]| Fields::new(bytes).vint();
        assert_eq!(vint(&[0x05]).unwrap(), 5);
        assert_eq!(vint(&[0x80, 0x01]).unwrap(), 128);
        // RAR reserves space for numbers it learns later.
        assert_eq!(vint(&[0x85, 0x80, 0x80, 0x00]).unwrap(), 5);
        let max = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01];
        assert_eq!(vint(&max).unwrap(), u64::MAX);
        let mut too_large = max;
        too_large[9] = 0x02;
        assert!(vint(&too_large).is_err());
        assert!(vint(&[0x80; 11]).is_err());
        assert!(vint(&[0x80]).is_err());
    }

    #[test]
    fn reading_stops_at_the_end() {
        let mut fields = Fields::new(&[2, 7, 8, 1]);
        assert_eq!(fields.counted().unwrap(), [7, 8]);
        assert!(fields.u16().is_err());
        assert_eq!(fields.u8().unwrap(), 1);
        assert!(fields.is_empty());
    }
}
