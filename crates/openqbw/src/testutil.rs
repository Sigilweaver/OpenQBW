//! Helpers for unit tests that build synthetic page stores.

use std::io::Write;

use opensqlany::{ApModel, Leniency, PageStore, ReadOptions};

/// Write the CRC-32 footer of a 4096-byte page.
pub(crate) fn seal(page: &mut [u8]) {
    let crc = crc32fast::hash(&page[..0xFFC]);
    page[0xFFC..0x1000].copy_from_slice(&crc.to_le_bytes());
}

/// Seal every page of `bytes` and wrap it without superblock checks.
pub(crate) fn sealed_store(mut bytes: Vec<u8>) -> PageStore {
    for p in bytes.chunks_mut(0x1000) {
        seal(p);
    }
    PageStore::from_bytes_unchecked(bytes).unwrap()
}

/// A model for a synthetic store that has no pure-AP calibration pages.
pub(crate) fn lenient_model(store: &PageStore) -> ApModel {
    ApModel::learn(
        store,
        &ReadOptions::strict().with_leniency(Leniency::KEYSTREAM),
    )
    .unwrap()
}

/// 4096 high-entropy bytes, different for each `seed`.
pub(crate) fn noise(seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(0xdead_beef);
    (0..4096)
        .map(|_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (x >> 16) as u8
        })
        .collect()
}

/// `data` as a zlib stream.
pub(crate) fn zlib(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// Plaintext of a synthetic long-value page: sector 0 holds the page number,
/// the header bytes and a short zlib stream, rotated to start at offset 101.
/// The other sectors are noise.
pub(crate) fn long_value_page(pn: u64) -> Vec<u8> {
    let mut sector = [0u8; 512];
    sector[..4].copy_from_slice(&u32::try_from(pn).unwrap().to_le_bytes());
    sector[16..18].copy_from_slice(&[0x04, 0x14]);
    let stream = zlib(&noise(7)[..200]);
    sector[40..40 + stream.len()].copy_from_slice(&stream);
    sector.rotate_right(101);
    let mut page = noise(u32::try_from(pn).unwrap());
    page[..512].copy_from_slice(&sector);
    page[0xFF2] = b'E';
    page
}

/// Encode `plain[..0xFF0]` as an AP-ciphered `E` page: per sector,
/// `stored = plain + base + i * step` with `base = bv + pn + si - bias`.
pub(crate) fn encode_e_page(pn: u64, bv: u8, step: u8, plain: &[u8]) -> Vec<u8> {
    let bias = (pn % 16) as u8 / 2 * 4;
    let mut out = vec![0u8; 4096];
    for si in 0..8usize {
        let off = si * 512;
        let end = if si == 7 { 0xFF0 } else { off + 512 };
        let base = bv
            .wrapping_add(pn as u8)
            .wrapping_add(si as u8)
            .wrapping_sub(bias);
        for i in off..end {
            out[i] = plain[i]
                .wrapping_add(base)
                .wrapping_add(((i - off) as u8).wrapping_mul(step));
        }
    }
    out[0xFF2] = b'E';
    out
}
