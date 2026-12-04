//! What the driver said of a result's values' storage classes ([`DbEvent::Classes`]), page by
//! page: for each column, the rows whose value is of another class than its shown form says
//! ([`StorageClass::of_shown`]). Those are rare (text that spells a blob, a number or an
//! infinity, text that is not UTF-8), but a column may hold one in every row (hexadecimal text),
//! so each class is kept as one bit a row.
//!
//! [`DbEvent::Classes`]: crate::driver::DbEvent::Classes

use crate::driver::{StorageClass, StorageClasses};

/// The storage classes of a result's values that their shown form does not say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Classes {
    /// By column, then by class (in the order of [`StorageClass::ALL`]): the rows whose value
    /// is of that class where its form says another.
    columns: Vec<[Rows; 5]>,
}

/// Rows, one bit each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Rows(Vec<u64>);

impl Rows {
    fn set(&mut self, row: usize) {
        let (word, bit) = (row / 64, row % 64);
        if self.0.len() <= word {
            self.0.resize(word + 1, 0);
        }
        self.0[word] |= 1 << bit;
    }

    fn has(&self, row: usize) -> bool {
        self.0.get(row / 64).is_some_and(|w| w & (1 << (row % 64)) != 0)
    }
}

impl Classes {
    /// The classes of a result's first page.
    pub fn new(page: &StorageClasses) -> Self {
        let mut classes = Self::default();
        classes.add(0, page);
        classes
    }

    /// The classes of a page whose first row is row `first` of the result.
    pub fn add(&mut self, first: usize, page: &StorageClasses) {
        for &(row, col, class) in &page.0 {
            if self.columns.len() <= col {
                self.columns.resize_with(col + 1, Default::default);
            }
            let at = StorageClass::ALL.iter().position(|c| *c == class).unwrap_or_default();
            self.columns[col][at].set(first + row);
        }
    }

    /// The class of the value at `row` of column `col`, shown as `v`.
    pub fn of(&self, row: usize, col: usize, v: &str) -> StorageClass {
        let Some(column) = self.columns.get(col) else { return StorageClass::of_shown(v) };
        StorageClass::ALL
            .iter()
            .zip(column)
            .find(|(_, rows)| rows.has(row))
            .map_or_else(|| StorageClass::of_shown(v), |(class, _)| *class)
    }
}

#[cfg(test)]
mod tests;
