//! Opaque-page classification.
//!
//! Some E-pages in QuickBooks `.qbw` files are not standard AP ciphertext:
//! their plaintext is high-entropy (Shannon entropy >= 7.5 bits/byte) under
//! every candidate `bv`, no QB-anchor decoder accepts them, and sibling
//! pages within the same 8-page block - which decode normally - cannot
//! "lend" their `bv` either. The most likely interpretation is that these
//! pages carry compressed or separately-encrypted blobs managed by the
//! SA17 long-data / overflow subsystem.
//!
//! This module provides an explicit predicate so the verify pipeline can:
//!
//! 1. Account for them as a known sub-class rather than "decode failed";
//! 2. Skip them in line-item / header scans, preventing spurious anchor
//!    hits from random bytes.
//!
//! One kind of high-entropy page is recognised and counted apart: a long-value
//! page holding a zlib stream (see [`is_compressed_long_value`]).

use crate::decode::decode_page;
use flate2::{Decompress, FlushDecompress, Status};
use opensqlany::{ApModel, PageStore, PageType, SECTOR_SIZE};

const TRAILER_START: usize = 0xFF0;

/// Shannon entropy of `bytes` in bits/byte (0.0 .. 8.0).
fn shannon_entropy(bytes: &[u8]) -> f64 {
    let mut hist = [0u32; 256];
    for &b in bytes {
        hist[b as usize] += 1;
    }
    let total = bytes.len() as f64;
    if total == 0.0 {
        return 0.0;
    }
    let mut h = 0.0;
    for &c in &hist {
        if c == 0 {
            continue;
        }
        let p = c as f64 / total;
        h -= p * p.log2();
    }
    h
}

/// Threshold (bits/byte) above which the page body is treated as
/// uniformly-random. Empirically every page in the four-file test corpus
/// that survives all four bv-recovery tiers scores in `[7.5, 8.0)`; pages
/// that *do* decode have body entropy well below 7.5 once the AP cipher is
/// removed.
pub const OPAQUE_ENTROPY_THRESHOLD: f64 = 7.5;

/// Returns `true` if the decoded page body is indistinguishable from random
/// data, meaning no decoder produced readable content for it.
///
/// `plain_page` is the page after the AP cipher has been removed (the stored
/// bytes are ciphertext and always measure near 8 bits/byte, whatever they
/// hold). Tests only the body region `0..0xFF0`; the trailer is plaintext and
/// would skew the entropy slightly.
pub fn is_opaque_high_entropy(plain_page: &[u8]) -> bool {
    if plain_page.len() < TRAILER_START {
        return false;
    }
    shannon_entropy(&plain_page[..TRAILER_START]) >= OPAQUE_ENTROPY_THRESHOLD
}

/// Page header bytes 16 and 17 of a long-value page.
const LONG_VALUE_HEADER: [u8; 2] = [0x04, 0x14];

/// Compressed bytes a zlib stream cut off by the end of the sector must
/// decode without error. Of 200,000 random inputs behind a zlib header, none
/// got this far.
const MIN_CUT_STREAM: usize = 256;

/// `true` if `data` starts with a zlib stream that ends with a valid checksum,
/// or that runs off the end of `data` after at least [`MIN_CUT_STREAM`] bytes
/// without a decode error.
fn inflates(data: &[u8]) -> bool {
    let mut z = Decompress::new(true);
    let mut out = [0u8; 4096];
    loop {
        let before = (z.total_in(), z.total_out());
        // `total_in` never exceeds the input length, so the slice is in range.
        let rest = &data[before.0 as usize..];
        match z.decompress(rest, &mut out, FlushDecompress::None) {
            // Not a stream: the caller keeps the page counted as opaque.
            Err(_) => return false,
            Ok(Status::StreamEnd) => return true,
            Ok(_) if (z.total_in(), z.total_out()) == before => {
                return rest.is_empty() && data.len() >= MIN_CUT_STREAM;
            }
            Ok(_) => {}
        }
    }
}

/// `true` if sector 0 of the decoded page `pn` is the start of a long-value
/// page holding a zlib stream.
///
/// The sector is stored rotated. The logical page starts where the page number
/// (u32 LE) is, has [`LONG_VALUE_HEADER`] at offset 16, and wraps to the start
/// of the sector. Only sector 0 is read, since it is the only sector whose
/// rotation the page itself gives.
///
/// This does not mean the rest of the page decoded correctly, and nothing is
/// extracted from it.
fn is_compressed_long_value(pn: u64, plain_page: &[u8]) -> bool {
    let (Ok(pn), Some(stored)) = (u32::try_from(pn), plain_page.first_chunk::<SECTOR_SIZE>())
    else {
        return false;
    };
    let pn = pn.to_le_bytes();
    (0..SECTOR_SIZE).any(|start| {
        let mut sector = *stored;
        sector.rotate_left(start);
        sector[..4] == pn
            && sector[16..18] == LONG_VALUE_HEADER
            && (18..SECTOR_SIZE - 1).any(|i| {
                sector[i] == 0x78
                    && matches!(sector[i + 1], 0x01 | 0x5e | 0x9c | 0xda)
                    && inflates(&sector[i..])
            })
    })
}

/// Share of `E` pages above which a file is treated as unreadable content
/// (for example a password-protected file) rather than a readable file with
/// a few opaque blobs. Not measured on a corpus.
pub const OPAQUE_FILE_FRACTION: f64 = 0.5;

/// Counts of `E` pages in a store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct OpaqueCount {
    /// `E` pages whose body is indistinguishable from random bytes, other
    /// than those counted in `compressed`.
    pub(crate) opaque: u64,
    /// High-entropy `E` pages recognised as compressed long values.
    pub(crate) compressed: u64,
    /// All `E` pages.
    pub(crate) extent: u64,
}

impl OpaqueCount {
    /// `true` when more than [`OPAQUE_FILE_FRACTION`] of the `E` pages are
    /// opaque.
    pub(crate) fn mostly_opaque(&self) -> bool {
        self.extent > 0 && self.opaque as f64 / self.extent as f64 > OPAQUE_FILE_FRACTION
    }
}

/// Count opaque and total `E` pages in `store`.
///
/// Each page is decoded the way the line-item scan decodes it (`decode_page`: confirmed
/// keystream, QB anchor bv, then the lenient `model` fallback) before its entropy is measured.
pub(crate) fn count_opaque_pages(store: &PageStore, model: &ApModel) -> crate::Result<OpaqueCount> {
    let mut c = OpaqueCount {
        opaque: 0,
        compressed: 0,
        extent: 0,
    };
    for pn in 1..store.page_count() {
        let page = store
            .page(pn)
            .map_err(|e| crate::Error::from_store(e, Some(pn)))?;
        if page.trailer().page_type() != PageType::Extent {
            continue;
        }
        c.extent += 1;
        // A page no decoder can read is opaque. The line-item scan decodes
        // the same page and reports the decode error itself.
        match decode_page(store, model, pn) {
            Ok(d) if !is_opaque_high_entropy(d.bytes()) => {}
            Ok(d) if is_compressed_long_value(pn, d.bytes()) => c.compressed += 1,
            _ => c.opaque += 1,
        }
    }
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::encode_e_page;

    #[test]
    fn all_zeros_is_not_opaque() {
        let raw = [0u8; 4096];
        assert!(!is_opaque_high_entropy(&raw));
    }

    #[test]
    fn pseudo_random_is_opaque() {
        let mut raw = [0u8; 4096];
        let mut x: u32 = 0xdeadbeef;
        for b in raw.iter_mut() {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            *b = (x >> 16) as u8;
        }
        assert!(is_opaque_high_entropy(&raw));
    }

    #[test]
    fn sparse_page_with_anchor_is_not_opaque() {
        let mut raw = [0u8; 4096];
        // Mostly zeros, a few scattered structural bytes.
        for i in (0..0xFF0).step_by(64) {
            raw[i] = 0x07;
            raw[i + 1] = 0x00;
            raw[i + 2] = 0xD5;
            raw[i + 3] = 0x0B;
        }
        assert!(!is_opaque_high_entropy(&raw));
    }

    #[test]
    fn mostly_opaque_needs_more_than_half() {
        let c = |opaque, extent| OpaqueCount {
            opaque,
            compressed: 0,
            extent,
        };
        assert!(!c(0, 0).mostly_opaque());
        assert!(!c(5, 10).mostly_opaque());
        assert!(c(6, 10).mostly_opaque());
    }

    #[test]
    fn short_slice_does_not_panic() {
        let raw = [0u8; 100];
        assert!(!is_opaque_high_entropy(&raw));
    }

    #[test]
    fn encoded_readable_pages_are_not_opaque() {
        // Sparse plaintext, as a real data page is, stored under the AP
        // cipher. The cipher ramp makes the stored bytes look uniform, so
        // entropy must be judged on the decoded body.
        let mut plain = vec![0u8; 4096];
        for i in (0..TRAILER_START).step_by(64) {
            plain[i] = 0x07;
        }
        let mut bytes = vec![0u8; 4096];
        for pn in 1..=4u64 {
            bytes.extend(encode_e_page(pn, 0x5a, 7, &plain));
        }
        let store = crate::testutil::sealed_store(bytes);
        let model = crate::testutil::lenient_model(&store);
        let c = count_opaque_pages(&store, &model).unwrap();
        assert_eq!((c.opaque, c.extent), (0, 4));
    }

    #[test]
    fn compressed_long_value_pages_are_counted_apart() {
        use crate::testutil::{long_value_page, noise};
        let mut bytes = vec![0u8; 4096];
        for pn in 1..=4u64 {
            bytes.extend(encode_e_page(pn, 0x5a, 7, &long_value_page(pn)));
        }
        bytes.extend(encode_e_page(5, 0x5a, 7, &noise(5)));
        let store = crate::testutil::sealed_store(bytes);
        let model = crate::testutil::lenient_model(&store);
        let c = count_opaque_pages(&store, &model).unwrap();
        assert_eq!((c.compressed, c.opaque, c.extent), (4, 1, 5));
    }

    #[test]
    fn long_value_test_needs_page_number_header_and_stream() {
        use crate::testutil::{long_value_page, noise};
        let page = long_value_page(9);
        assert!(is_compressed_long_value(9, &page));
        assert!(!is_compressed_long_value(10, &page), "other page number");
        assert!(!is_compressed_long_value(9, &noise(9)));
        assert!(!is_compressed_long_value(9, &page[..100]), "short slice");
        // The synthetic sector starts at offset 101 of the stored sector.
        let mut other_kind = page.clone();
        other_kind[101 + 17] = 0x13;
        assert!(!is_compressed_long_value(9, &other_kind));
        let mut no_stream = page.clone();
        no_stream[101 + 40] = 0;
        assert!(!is_compressed_long_value(9, &no_stream));
    }

    #[test]
    fn cut_off_stream_needs_enough_clean_bytes() {
        let stream = crate::testutil::zlib(&crate::testutil::noise(1)[..600]);
        assert!(inflates(&stream));
        assert!(inflates(&stream[..MIN_CUT_STREAM]));
        assert!(!inflates(&stream[..MIN_CUT_STREAM - 1]));
        // A bad block type right after the zlib header.
        assert!(!inflates(&[0x78, 0x9c, 0x07, 0x00]));
    }

    #[test]
    fn threshold_is_seventy_five_tenths() {
        // Sanity check the published constant.
        assert!((OPAQUE_ENTROPY_THRESHOLD - 7.5).abs() < 1e-9);
    }
}
