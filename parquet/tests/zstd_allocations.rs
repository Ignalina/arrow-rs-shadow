// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: See the NOTICE file distributed with this work for additional information regarding copyright ownership
// SPDX-FileContributor: Licensed to the Apache Software Foundation (ASF) under one or more contributor license agreements

//! The zstd codec keeps its contexts and works in the caller's vectors: after
//! warm-up, a page costs no allocation in either direction.

#![cfg(any(feature = "zstd", feature = "zstd-mzstd"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use parquet::basic::{Compression, ZstdLevel};
use parquet::compression::{CodecOptionsBuilder, create_codec};

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

/// Counts the allocations of the calling thread. A C library's own `malloc`
/// calls do not pass through it.
struct CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn count() {
    let _ = ALLOCATIONS.try_with(|allocations| allocations.set(allocations.get() + 1));
}

/// The number of allocations the calling thread made while running `f`.
fn allocations_in(f: impl FnOnce()) -> u64 {
    let before = ALLOCATIONS.with(Cell::get);
    f();
    ALLOCATIONS.with(Cell::get) - before
}

// SAFETY: every call is passed on to the system allocator unchanged.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[test]
fn zstd_codec_does_not_allocate_per_page() {
    const PAGES: u64 = 100;
    let mut codec = create_codec(
        Compression::ZSTD(ZstdLevel::default()),
        &CodecOptionsBuilder::default().build(),
    )
    .unwrap()
    .unwrap();
    // A page of one block and a page of several blocks.
    let inputs: Vec<Vec<u8>> = [64 * 1024, 1024 * 1024]
        .into_iter()
        .map(|len: u32| {
            (0..len / 4)
                .flat_map(|i| (i % 1000).to_le_bytes())
                .collect()
        })
        .collect();

    let mut pages: Vec<Vec<u8>> = vec![Vec::new(); inputs.len()];
    let mut output = Vec::new();
    // Warm up: the contexts and the vectors grow to their working size.
    for _ in 0..2 {
        for (input, page) in inputs.iter().zip(&mut pages) {
            page.clear();
            codec.compress(input, page).unwrap();
            output.clear();
            codec
                .decompress(page, &mut output, Some(input.len()))
                .unwrap();
            assert_eq!(input, &output);
        }
    }

    let written = allocations_in(|| {
        for _ in 0..PAGES / 2 {
            for (input, page) in inputs.iter().zip(&mut pages) {
                page.clear();
                codec.compress(input, page).unwrap();
            }
        }
    });
    assert_eq!(written, 0, "allocations while writing {PAGES} pages");

    let read = allocations_in(|| {
        for _ in 0..PAGES / 2 {
            for (input, page) in inputs.iter().zip(&pages) {
                output.clear();
                let len = codec
                    .decompress(page, &mut output, Some(input.len()))
                    .unwrap();
                assert_eq!(len, input.len());
            }
        }
    });
    assert_eq!(read, 0, "allocations while reading {PAGES} pages");
}
