//! The tables of an installer package.
//!
//! All text is in two streams. `_StringData` has the characters of all strings, one after the
//! other, and `_StringPool` their lengths:
//!
//! | `_StringPool` | |
//! |---|---|
//! | 0 u32 | code page; the highest bit is set if references have 3 bytes instead of 2 |
//! | 4 … | u16 length and u16 number of uses for each string, beginning with number 1 |
//!
//! If the length is 0 but the number is not, it is the upper half of the length of the string that
//! the next record describes.
//!
//! Tables are stored by columns: first the values of the first column for all rows, and so
//! on. What columns there are is in the table `_Columns`: name of the table, number, name, and
//! type.
//!
//! | Type | Value |
//! |---|---|
//! | bit 11 is set | u16, or 3 bytes: number of the string, 0 if there is none |
//! | bit 11 is set, but neither 8 bits below nor bits 9 and 10 | u16: there is a stream for the value |
//! | lowest byte is 4 | u32, 80000000 more than the number, 0 if there is none |
//! | others | u16, 8000 more than the number, 0 if there is none |

use std::{collections::HashMap, ops::Range};

use babydeer_core::{Error, Result};

use crate::fields::Fields;

/// The text of a package.
#[derive(Debug, Default)]
pub(super) struct Strings {
    /// Number of the code page, 0 if it is not known.
    pub code_page: u32,
    /// References have 3 bytes.
    has_long_references: bool,
    places: Vec<Range<usize>>,
    data: Vec<u8>,
}

impl Strings {
    pub fn new(pool: &[u8], data: Vec<u8>) -> Result<Self> {
        const LONG_REFERENCES: u32 = 1 << 31;
        let damaged = || Error::corrupt("the strings of the package are damaged");
        let mut fields = Fields(pool);
        let head = fields.u32().ok_or_else(damaged)?;
        let mut strings = Strings {
            code_page: head & !LONG_REFERENCES,
            has_long_references: head & LONG_REFERENCES != 0,
            places: vec![Range::default()],
            data,
        };
        let mut at = 0usize;
        let mut upper = 0;
        while let (Some(len), Some(uses)) = (fields.u16(), fields.u16()) {
            if len == 0 && uses != 0 && upper == 0 {
                upper = usize::from(uses);
                continue;
            }
            let end = at.checked_add(upper << 16 | usize::from(len));
            let end = end
                .filter(|end| *end <= strings.data.len())
                .ok_or_else(damaged)?;
            strings.places.push(at..end);
            (at, upper) = (end, 0);
        }
        Ok(strings)
    }

    fn get(&self, number: u32) -> &[u8] {
        let place = self.places.get(number as usize);
        place
            .and_then(|place| self.data.get(place.clone()))
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Type {
    Text,
    Short,
    Long,
}

impl Type {
    fn new(number: u16) -> Self {
        match number {
            // A value in a stream of its own.
            _ if number & 0x0eff == 0x0800 => Type::Short,
            _ if number & 0x0800 != 0 => Type::Text,
            _ if number & 0xff == 4 => Type::Long,
            _ => Type::Short,
        }
    }

    fn len(self, strings: &Strings) -> usize {
        match self {
            Type::Text if strings.has_long_references => 3,
            Type::Text | Type::Short => 2,
            Type::Long => 4,
        }
    }
}

/// Number, name and type of a column.
type Column = (i32, Vec<u8>, Type);

/// The columns of all tables.
#[derive(Debug)]
pub(super) struct Schema(HashMap<Vec<u8>, Vec<(Vec<u8>, Type)>>);

impl Schema {
    /// From the content of `_Columns`.
    pub fn new(data: Vec<u8>, strings: &Strings) -> Self {
        let columns = [
            (b"Table".to_vec(), Type::Text),
            (b"Number".to_vec(), Type::Short),
            (b"Name".to_vec(), Type::Text),
            (b"Type".to_vec(), Type::Short),
        ];
        let table = Table::new(&columns, data, strings);
        let mut tables: HashMap<Vec<u8>, Vec<Column>> = HashMap::new();
        for row in 0..table.rows {
            let kind = table.number(row, "Type").unwrap_or(0);
            let column = (
                table.number(row, "Number").unwrap_or(0),
                table.text(row, "Name").to_vec(),
                // The type is not a number, but a set of bits.
                Type::new(kind as u16),
            );
            let name = table.text(row, "Table").to_vec();
            tables.entry(name).or_default().push(column);
        }
        let sorted = tables.into_iter().map(|(name, mut columns)| {
            columns.sort_by_key(|(number, ..)| *number);
            let columns = columns.into_iter().map(|(_, name, kind)| (name, kind));
            (name, columns.collect())
        });
        Schema(sorted.collect())
    }

    /// `data` is the content of the table `name`.
    pub fn table<'a>(&'a self, name: &str, data: Vec<u8>, strings: &'a Strings) -> Table<'a> {
        let columns = self.0.get(name.as_bytes());
        Table::new(columns.map_or(&[], |c| &c[..]), data, strings)
    }
}

/// A table with its rows.
#[derive(Debug)]
pub(super) struct Table<'a> {
    strings: &'a Strings,
    columns: Vec<(&'a [u8], Type, usize)>,
    data: Vec<u8>,
    pub rows: usize,
}

impl<'a> Table<'a> {
    fn new(columns: &'a [(Vec<u8>, Type)], data: Vec<u8>, strings: &'a Strings) -> Self {
        let row_len: usize = columns.iter().map(|(_, kind)| kind.len(strings)).sum();
        let rows = data.len().checked_div(row_len).unwrap_or(0);
        let mut start = 0;
        let columns = columns.iter().map(|(name, kind)| {
            let at = start;
            start += rows * kind.len(strings);
            (&name[..], *kind, at)
        });
        Table {
            strings,
            columns: columns.collect(),
            data,
            rows,
        }
    }

    fn value(&self, row: usize, column: &str) -> Option<(Type, u32)> {
        let mut columns = self.columns.iter();
        let (_, kind, at) = columns.find(|(name, ..)| *name == column.as_bytes())?;
        let len = kind.len(self.strings);
        let mut bytes = [0; 4];
        bytes[..len].copy_from_slice(self.data.get(at + row * len..)?.get(..len)?);
        Some((*kind, u32::from_le_bytes(bytes)))
    }

    /// `None` if there is no value.
    pub fn number(&self, row: usize, column: &str) -> Option<i32> {
        match self.value(row, column)? {
            (_, 0) | (Type::Text, _) => None,
            (Type::Short, value) => Some(value as i32 - 0x8000),
            (Type::Long, value) => Some((value ^ 0x8000_0000) as i32),
        }
    }

    /// Empty if there is no value.
    pub fn text(&self, row: usize, column: &str) -> &'a [u8] {
        match self.value(row, column) {
            Some((Type::Text, number)) => self.strings.get(number),
            _ => &[],
        }
    }
}
