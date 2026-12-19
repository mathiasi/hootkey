// SPDX-License-Identifier: GPL-3.0-or-later
//! Pixels read from a monitor.

#![forbid(unsafe_code)]

use hootkey_core::Rect;
use hootkey_core::space::Image;

/// Areas of one monitor's image, BGRA, each packed row after row. A
/// reader clears it and fills it, so one buffer can be used for every read.
#[derive(Clone, Debug, Default)]
pub struct PixelBuffer {
    bytes: Vec<u8>,
    parts: Vec<Part>,
    opened_first: bool,
}

#[derive(Clone, Copy, Debug)]
struct Part {
    area: Rect<Image>,
    offset: usize,
}

/// One area's pixels.
#[derive(Clone, Copy, Debug)]
pub struct AreaPixels<'a> {
    pub area: Rect<Image>,
    /// `area.h` rows of `stride` bytes.
    pub bgra: &'a [u8],
    pub stride: usize,
}

impl PixelBuffer {
    pub fn clear(&mut self) {
        self.bytes.clear();
        self.parts.clear();
        self.opened_first = false;
    }

    pub fn len(&self) -> usize {
        self.parts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn get(&self, i: usize) -> Option<AreaPixels<'_>> {
        let part = self.parts.get(i)?;
        let stride = part.area.w as usize * 4;
        let len = stride * part.area.h as usize;
        Some(AreaPixels {
            area: part.area,
            bgra: self.bytes.get(part.offset..part.offset + len)?,
            stride,
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = AreaPixels<'_>> {
        (0..self.len()).filter_map(|i| self.get(i))
    }

    /// For backends: adds `area` and returns its bytes, zeroed, to fill
    /// row after row.
    pub fn push(&mut self, area: Rect<Image>) -> &mut [u8] {
        let offset = self.bytes.len();
        let len = area.w as usize * 4 * area.h as usize;
        self.bytes.resize(offset + len, 0);
        self.parts.push(Part { area, offset });
        &mut self.bytes[offset..]
    }

    /// For backends: row `row` of the area pushed as number `i`, to fill.
    pub fn row_mut(&mut self, i: usize, row: usize) -> Option<&mut [u8]> {
        let part = self.parts.get(i)?;
        if row >= part.area.h as usize {
            return None;
        }
        let stride = part.area.w as usize * 4;
        let at = part.offset + row * stride;
        self.bytes.get_mut(at..at + stride)
    }

    /// For backends: this read had to open the image before it could copy.
    pub fn set_opened_first(&mut self) {
        self.opened_first = true;
    }

    /// Whether the read opened the image first, perhaps on a new device. Its
    /// time then says nothing of what the next one takes.
    pub fn opened_first(&self) -> bool {
        self.opened_first
    }

    /// Bytes held, for the log.
    pub fn bytes(&self) -> usize {
        self.bytes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_come_back_in_order_with_their_rows() {
        let mut buf = PixelBuffer::default();
        buf.push(Rect::at(0, 0, 2, 1)).copy_from_slice(&[1; 8]);
        buf.push(Rect::at(5, 5, 1, 2)).copy_from_slice(&[2; 8]);
        assert_eq!(buf.len(), 2);
        let b = buf.get(1).unwrap();
        assert_eq!(b.area, Rect::at(5, 5, 1, 2));
        assert_eq!(b.stride, 4);
        assert_eq!(b.bgra, &[2; 8]);
        assert_eq!(buf.iter().count(), 2);
        assert_eq!(buf.bytes(), 16);
    }

    #[test]
    fn a_row_is_filled_in_its_own_area() {
        let mut buf = PixelBuffer::default();
        buf.push(Rect::at(0, 0, 2, 1));
        buf.push(Rect::at(5, 5, 1, 2));
        buf.row_mut(1, 1).unwrap().fill(7);
        assert_eq!(buf.get(0).unwrap().bgra, &[0; 8]);
        assert_eq!(buf.get(1).unwrap().bgra, &[0, 0, 0, 0, 7, 7, 7, 7]);
        assert!(buf.row_mut(1, 2).is_none());
        assert!(buf.row_mut(2, 0).is_none());
    }

    #[test]
    fn clearing_keeps_nothing() {
        let mut buf = PixelBuffer::default();
        buf.push(Rect::at(0, 0, 3, 3));
        buf.set_opened_first();
        buf.clear();
        assert!(!buf.opened_first());
        assert!(buf.is_empty());
        assert!(buf.get(0).is_none());
        assert_eq!(buf.bytes(), 0);
    }
}
