// SPDX-License-Identifier: GPL-2.0-only
//! A list of numbers that lives in the heap, or in a piece of memory given
//! to it by hand: a conversation's memory of its text is larger than the
//! heap of a phone (about 2.7 GB for 100,000 tokens), so it is placed in
//! the memory beside it, as the model's weights are.

use alloc::vec::Vec;
use core::ops::{Deref, DerefMut};

pub struct List<T: Copy> {
    /// the heap's list, when no memory was given
    own: Vec<T>,
    /// the memory given: its start and how many it holds; null: none
    at: *mut T,
    cap: usize,
    len: usize,
}

// SAFETY: the memory given belongs to this list alone
unsafe impl<T: Copy + Send> Send for List<T> {}
unsafe impl<T: Copy + Sync> Sync for List<T> {}

impl<T: Copy> List<T> {
    pub const fn new() -> List<T> {
        List { own: Vec::new(), at: core::ptr::null_mut(), cap: 0, len: 0 }
    }

    /// Moves the list into memory of its own: `at` holds `cap` of them.
    ///
    /// # Safety
    /// `at` is aligned for T, `cap` of them fit there, and nothing else
    /// uses that memory for as long as the list lives.
    pub unsafe fn place(&mut self, at: *mut T, cap: usize) {
        let n = self.len().min(cap);
        // SAFETY: the caller gives the memory; `n` fit in it
        unsafe { core::ptr::copy_nonoverlapping(self.as_ptr(), at, n) };
        self.own = Vec::new();
        (self.at, self.cap, self.len) = (at, cap, n);
    }

    fn placed(&self) -> bool {
        !self.at.is_null()
    }

    /// Makes room for `more`; in the memory given there is as much as
    /// there is (`feed` stops a conversation before it is full).
    pub fn reserve_exact(&mut self, more: usize) {
        if !self.placed() {
            self.own.reserve_exact(more);
        }
    }

    pub fn clear(&mut self) {
        self.truncate(0);
    }

    pub fn truncate(&mut self, n: usize) {
        if self.placed() {
            self.len = self.len.min(n);
        } else {
            self.own.truncate(n);
        }
    }

    pub fn extend_from_slice(&mut self, from: &[T]) {
        self.extend(from.iter().copied());
    }

    /// The memory given, if it is full: the list goes back to the heap
    /// (only when `feed` was not told of the limit).
    fn spill(&mut self) {
        let mut own = Vec::with_capacity(self.len * 2);
        own.extend_from_slice(self);
        (self.own, self.at, self.cap, self.len) = (own, core::ptr::null_mut(), 0, 0);
    }
}

impl<T: Copy> Extend<T> for List<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, items: I) {
        for x in items {
            if self.placed() && self.len == self.cap {
                self.spill();
            }
            if self.placed() {
                // SAFETY: below the room given
                unsafe { self.at.add(self.len).write(x) };
                self.len += 1;
            } else {
                self.own.push(x);
            }
        }
    }
}

impl<T: Copy> Deref for List<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        if self.placed() {
            // SAFETY: the first `len` of the memory given are written
            unsafe { core::slice::from_raw_parts(self.at, self.len) }
        } else {
            &self.own
        }
    }
}

impl<T: Copy> DerefMut for List<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        if self.placed() {
            // SAFETY: as above, and the list is borrowed mutably
            unsafe { core::slice::from_raw_parts_mut(self.at, self.len) }
        } else {
            &mut self.own
        }
    }
}

/// A copy is in the heap (a copy to go back to is the start of a
/// conversation, much smaller than all of it).
impl<T: Copy> Clone for List<T> {
    fn clone(&self) -> List<T> {
        List::from(self.to_vec())
    }
}

impl<T: Copy> From<Vec<T>> for List<T> {
    fn from(own: Vec<T>) -> List<T> {
        List { own, at: core::ptr::null_mut(), cap: 0, len: 0 }
    }
}

impl<T: Copy> FromIterator<T> for List<T> {
    fn from_iter<I: IntoIterator<Item = T>>(items: I) -> List<T> {
        List::from(items.into_iter().collect::<Vec<T>>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placed_and_in_the_heap_alike() {
        let mut room = [0u16; 8];
        let (mut a, mut b) = (List::<u16>::new(), List::<u16>::new());
        b.extend_from_slice(&[9, 8]);
        unsafe { b.place(room.as_mut_ptr(), room.len()) };
        b.clear();
        for l in [&mut a, &mut b] {
            l.extend_from_slice(&[1, 2, 3, 4, 5]);
            l.truncate(3);
            l.extend([7, 7]);
        }
        assert_eq!(&a[..], &b[..]);
        assert_eq!(&b[..], &[1, 2, 3, 7, 7]);
        // full: on to the heap, nothing lost
        b.extend_from_slice(&[1, 2, 3, 4, 5]);
        assert_eq!(b.len(), 10);
        assert_eq!(b.clone()[..], b[..]);
    }
}
