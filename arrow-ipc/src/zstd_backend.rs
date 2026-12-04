// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: See the NOTICE file distributed with this work for additional information regarding copyright ownership
// SPDX-FileContributor: Licensed to the Apache Software Foundation (ASF) under one or more contributor license agreements

//! The zstd implementation behind the IPC buffer codec.
//!
//! The `zstd` feature uses the C library through the `zstd` crate. The `zstd-mzstd` feature uses
//! the pure-Rust `mzstd` crate, which writes the same frames. With both features enabled the C
//! library is used, so that enabling `zstd-mzstd` never changes a build that already has `zstd`.

#[cfg(feature = "zstd")]
pub(crate) use c::*;
#[cfg(not(feature = "zstd"))]
pub(crate) use rust::*;

#[cfg(feature = "zstd")]
mod c {
    use std::io::{self, Read};
    use std::ops::RangeInclusive;

    /// A reusable compression context.
    pub(crate) struct Compressor(zstd::bulk::Compressor<'static>);

    impl Compressor {
        pub(crate) fn new(level: i32) -> io::Result<Self> {
            zstd::bulk::Compressor::new(level).map(Self)
        }

        /// Appends one frame holding `input` to `output`.
        pub(crate) fn compress_append(
            &mut self,
            input: &[u8],
            output: &mut Vec<u8>,
        ) -> io::Result<()> {
            let start = output.len();
            output.reserve(zstd::zstd_safe::compress_bound(input.len()));

            let mut cursor = io::Cursor::new(output);
            cursor.set_position(start as u64);
            self.0.compress_to_buffer(input, &mut cursor)?;
            Ok(())
        }
    }

    /// A reusable decompression context.
    pub(crate) struct Decompressor(zstd::bulk::Decompressor<'static>);

    impl Decompressor {
        pub(crate) fn new() -> io::Result<Self> {
            zstd::bulk::Decompressor::new().map(Self)
        }

        /// Decompresses `input`, which must hold at most `capacity` bytes.
        pub(crate) fn decompress(&mut self, input: &[u8], capacity: usize) -> io::Result<Vec<u8>> {
            self.0.decompress(input, capacity)
        }
    }

    /// Calls `read` with a reader of the decompressed bytes of `input`.
    pub(crate) fn with_reader<T, E: From<io::Error>>(
        input: &[u8],
        read: impl FnOnce(&mut dyn Read) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut decoder = zstd::stream::read::Decoder::with_buffer(input)?;
        read(&mut decoder)
    }

    /// The compression levels the implementation accepts.
    pub(crate) fn compression_level_range() -> RangeInclusive<i32> {
        zstd::compression_level_range()
    }
}

#[cfg(not(feature = "zstd"))]
mod rust {
    use std::io::{self, Read};
    use std::ops::RangeInclusive;

    use mzstd::{DecodeLimits, DecoderConfig, EncoderConfig, Level};

    /// A reusable compression context.
    pub(crate) struct Compressor(mzstd::Compressor);

    impl Compressor {
        pub(crate) fn new(level: i32) -> io::Result<Self> {
            // As the C library reads a level: 0 is the default, others are clamped to the range.
            let level = match level {
                0 => Level::DEFAULT,
                level => Level::try_from(level.clamp(Level::MIN.get(), Level::MAX.get()))
                    .map_err(io::Error::other)?,
            };
            mzstd::Compressor::new(EncoderConfig::new().with_level(level))
                .map(Self)
                .map_err(io::Error::other)
        }

        /// Appends one frame holding `input` to `output`.
        pub(crate) fn compress_append(
            &mut self,
            input: &[u8],
            output: &mut Vec<u8>,
        ) -> io::Result<()> {
            let bound =
                mzstd::Compressor::max_compressed_size(input.len()).map_err(io::Error::other)?;
            output.reserve(bound);
            // The frame is written straight into the spare capacity: no temporary buffer and no
            // zero-fill of the bound.
            let written = self
                .0
                .compress_to_uninit(input, output.spare_capacity_mut())
                .map_err(io::Error::other)?;
            // SAFETY: `compress_to_uninit` initialized the first `written` bytes of the spare
            // capacity.
            unsafe { output.set_len(output.len() + written) };
            Ok(())
        }
    }

    /// A reusable decompression context.
    pub(crate) struct Decompressor(mzstd::Decompressor);

    impl Decompressor {
        pub(crate) fn new() -> io::Result<Self> {
            // One-shot decoding accepts every window a frame can declare, as the C library's
            // does; the output buffer bounds the memory.
            let limits = DecodeLimits::default().with_unbounded_window();
            Ok(Self(mzstd::Decompressor::new(
                DecoderConfig::default().with_limits(limits),
            )))
        }

        /// Decompresses `input`, which must hold at most `capacity` bytes.
        pub(crate) fn decompress(&mut self, input: &[u8], capacity: usize) -> io::Result<Vec<u8>> {
            // The returned vector is the only allocation: the frame is decoded straight into
            // its spare capacity.
            let mut output = Vec::with_capacity(capacity);
            let written = self
                .0
                .decompress_to_uninit(input, output.spare_capacity_mut())?;
            // SAFETY: `decompress_to_uninit` initialized the first `written` bytes of the spare
            // capacity.
            unsafe { output.set_len(written) };
            Ok(output)
        }
    }

    /// Calls `read` with a reader of the decompressed bytes of `input`.
    pub(crate) fn with_reader<T, E: From<io::Error>>(
        input: &[u8],
        read: impl FnOnce(&mut dyn Read) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut decompressor = mzstd::Decompressor::default();
        let mut decoder = decompressor.reader(input);
        read(&mut decoder)
    }

    /// The compression levels the implementation accepts.
    pub(crate) fn compression_level_range() -> RangeInclusive<i32> {
        Level::MIN.get()..=Level::MAX.get()
    }
}
