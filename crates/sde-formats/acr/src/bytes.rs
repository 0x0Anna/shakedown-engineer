//! Reading little-endian fields from untrusted bytes. Every read is checked
//! against what is left, so a wild count or offset ends in `None`.

use std::ops::Range;

pub(crate) struct Cursor<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) at: usize,
}

/// A text field: where its bytes are, without the closing zero.
#[derive(Debug, Clone, Default)]
pub(crate) struct TextSpan {
    bytes: Range<usize>,
    utf16: bool,
}

impl TextSpan {
    pub(crate) fn read(&self, data: &[u8]) -> String {
        let bytes = data.get(self.bytes.clone()).unwrap_or_default();
        if self.utf16 {
            let units = bytes.as_chunks::<2>().0.iter();
            let units: Vec<u16> = units.map(|b| u16::from_le_bytes(*b)).collect();
            String::from_utf16_lossy(&units)
        } else {
            // One byte a character: Unreal writes this form only for ASCII.
            bytes.iter().map(|&b| char::from(b)).collect()
        }
    }
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    /// The next `n` bytes, as a range of `data`.
    pub(crate) fn span(&mut self, n: usize) -> Option<Range<usize>> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.data.len())?;
        let span = self.at..end;
        self.at = end;
        Some(span)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let span = self.span(N)?;
        self.data[span].try_into().ok()
    }

    pub(crate) fn i32(&mut self) -> Option<i32> {
        self.array().map(i32::from_le_bytes)
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    /// A count or offset, which must not be negative.
    pub(crate) fn count(&mut self) -> Option<usize> {
        usize::try_from(self.i32()?).ok()
    }

    /// Unreal's `FString`: a length with its closing zero, negative for
    /// UTF-16, then the characters.
    pub(crate) fn text(&mut self) -> Option<TextSpan> {
        let length = self.i32()?;
        let utf16 = length < 0;
        let width = if utf16 { 2 } else { 1 };
        let size = usize::try_from(length.unsigned_abs())
            .ok()?
            .checked_mul(width)?;
        let mut bytes = self.span(size)?;
        bytes.end = bytes.end.saturating_sub(width).max(bytes.start);
        Some(TextSpan { bytes, utf16 })
    }
}
