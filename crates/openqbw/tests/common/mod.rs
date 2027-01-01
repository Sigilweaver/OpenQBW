//! A synthetic QuickBooks company file for integration tests.
//!
//! Built from the layouts documented in `SPECIFICATION.md` and the unit
//! tests; no real company file is involved. Page map:
//!
//! | page | type | content |
//! |------|------|---------|
//! | 0 | superblock | magic, version (3, 201, 12), `flags_06` |
//! | 1 | `@` | AP fill only, calibrates the keystream |
//! | 2 | `E` | `SYSTABLE` rows for the three tables below |
//! | 3 | `E` | empty |
//! | 4 | `E` | `abmc_invoice_header`: one header |
//! | 5 | `E` | `abmc_invoice_inventory_lineitem`: two invoice lines |
//! | 6 | `E` | `abmc_general_journal_inventory_lineitem`: a balanced pair |
//! | 7 | `E` | same table; with `bad_record`, one anchor with value length byte 0x5A |
//!
//! Every row page from 4 on has a page header naming its owner table, and
//! every `SYSTABLE` row carries that table's id in its prefix.
//!
//! The audit variant ([`synthetic_qbw_audit`]) gives page 5 to
//! `abmc_audit_lineitem`, and pages 4 and 6 to ids no table has.
//!
//! The counts variant ([`synthetic_qbw_counts`]) adds a bogus `SYSTABLE` row
//! (as [`synthetic_qbw_bad_root`]), a line on page 5 whose quantity is 3.0,
//! and page 8, the `abmc_bill_header` table, which repeats the header ID of
//! page 4 under another transaction type.

#![allow(dead_code)] // each test binary uses a different subset

pub const PAGE: usize = 4096;
const DATA_END: usize = 0xFF0;
const BV: u8 = 0x5A;

pub const HEADER_ID: &str = "0000000000001QBm";
pub const JOURNAL_ID: &str = "0000000000002JRn";
/// SA-day of every record (unix day 19800, 2024-03-18, under the crate's
/// offset).
pub const SA_DAY: u32 = 23_817;

/// The fixture as bytes. With `bad_record`, page 7 holds a line-item anchor
/// followed by a value length byte above 10.
pub fn synthetic_qbw(bad_record: bool) -> Vec<u8> {
    build(bad_record, false, false, false)
}

/// The fixture with a fourth `SYSTABLE` row, `abmc_bogus`, whose
/// `data_root_page` is page 1, the `@` calibration page.
pub fn synthetic_qbw_bad_root() -> Vec<u8> {
    build(false, true, false, false)
}

/// The fixture with one of each countable condition: an invalid root page, a
/// line-item anchor with quantity 3.0, and a header ID that appears on two
/// header pages under two transaction types (the first, in page order, is
/// `abmc_invoice_header`).
pub fn synthetic_qbw_counts() -> Vec<u8> {
    build(false, true, true, false)
}

/// The fixture where page 5 belongs to the audit trail and the owners of
/// pages 4 and 6 are not in the catalog. Page position still says what it does
/// in [`synthetic_qbw`].
pub fn synthetic_qbw_audit() -> Vec<u8> {
    build(false, false, false, true)
}

fn build(bad_record: bool, bad_root: bool, counts: bool, audit: bool) -> Vec<u8> {
    let mut pages: Vec<Vec<u8>> = Vec::new();
    pages.push(superblock());
    pages.push(encode(&[0u8; PAGE], 1, b'@', [3, 5, 7, 9, 11, 13, 15, 17]));

    let mut systable = vec![0u8; PAGE];
    put_systable_row(&mut systable, 0x100, 100, "abmc_invoice_header", 4, 4);
    put_systable_row(
        &mut systable,
        0x200,
        101,
        "abmc_invoice_inventory_lineitem",
        5,
        5,
    );
    put_systable_row(
        &mut systable,
        0x300,
        102,
        "abmc_general_journal_inventory_lineitem",
        6,
        7,
    );
    if bad_root {
        put_systable_row(&mut systable, 0x500, 103, "abmc_bogus", 1, 1);
    }
    if counts {
        put_systable_row(&mut systable, 0x600, 104, "abmc_bill_header", 8, 8);
    }
    for (at, id) in [
        (0x100, HEADER_TABLE),
        (0x200, LINE_TABLE),
        (0x300, JOURNAL_TABLE),
    ] {
        put_owner_id(&mut systable, at, id);
    }
    if counts {
        put_owner_id(&mut systable, 0x600, BILL_TABLE);
    }
    if audit {
        // No data root: the row names page owners and moves no page position.
        put_systable_row(&mut systable, 0x700, 105, "abmc_audit_lineitem", 0, 0);
        put_owner_id(&mut systable, 0x700, AUDIT_TABLE);
    }
    let owner = |normal: u32, in_audit: u32| if audit { in_audit } else { normal };
    pages.push(e_page(systable, 2));
    pages.push(e_page(vec![0u8; PAGE], 3));

    let mut header = vec![0u8; PAGE];
    put_header(&mut header, 0x400, HEADER_ID, 41);
    put_page_header(&mut header, 4, owner(HEADER_TABLE, 999));
    pages.push(e_page(header, 4));

    let mut invoice = vec![0u8; PAGE];
    put_lineitem(
        &mut invoice,
        0x400,
        HEADER_ID,
        b"ITEM000000000001",
        [0x02, 0x40, 0x0F, 0x04],
    );
    put_lineitem(
        &mut invoice,
        0x600,
        HEADER_ID,
        b"ITEM000000000002",
        [0x02, 0xBF, 0x2D, 0x22],
    );
    if counts {
        put_lineitem(
            &mut invoice,
            0x800,
            HEADER_ID,
            b"ITEM000000000009",
            [0x02, 0x40, 0x0F, 0x04],
        );
        invoice[0x800 + 21..0x800 + 25].copy_from_slice(&3.0f32.to_le_bytes());
    }
    put_page_header(&mut invoice, 5, owner(LINE_TABLE, AUDIT_TABLE));
    pages.push(e_page(invoice, 5));

    let mut journal = vec![0u8; PAGE];
    put_lineitem(
        &mut journal,
        0x400,
        JOURNAL_ID,
        b"ITEM000000000003",
        [0x02, 0x40, 0x2D, 0x01],
    );
    put_lineitem(
        &mut journal,
        0x600,
        JOURNAL_ID,
        b"ITEM000000000004",
        [0x02, 0xC0, 0x2D, 0x01],
    );
    put_page_header(&mut journal, 6, owner(JOURNAL_TABLE, 999));
    pages.push(e_page(journal, 6));

    let mut tail = vec![0u8; PAGE];
    if bad_record {
        put_lineitem(
            &mut tail,
            0x400,
            JOURNAL_ID,
            b"ITEM000000000005",
            [0x5A, 0x01, 0x02, 0x03],
        );
    }
    put_page_header(&mut tail, 7, JOURNAL_TABLE);
    pages.push(e_page(tail, 7));

    if counts {
        let mut bill = vec![0u8; PAGE];
        put_header(&mut bill, 0x400, HEADER_ID, 42);
        put_page_header(&mut bill, 8, BILL_TABLE);
        pages.push(e_page(bill, 8));
    }

    pages.concat()
}

fn superblock() -> Vec<u8> {
    let mut p = vec![0u8; PAGE];
    p[0x06] = 0x09;
    p[0x10..0x14].copy_from_slice(&3u32.to_le_bytes());
    p[0x14..0x18].copy_from_slice(&0xDA7A_BA5Eu32.to_le_bytes());
    p[0x18..0x1A].copy_from_slice(&201u16.to_le_bytes());
    p[0x1A..0x1C].copy_from_slice(&12u16.to_le_bytes());
    // Creation stamp: the SYSTABLE rows' stamp plus one minute, then the
    // constant `04 00`.
    p[0x2A..0x2E].copy_from_slice(&219_745_714u32.to_le_bytes());
    p[0x2E..0x30].copy_from_slice(&[0x04, 0x00]);
    seal(&mut p);
    p
}

/// An `E` page carrying the QuickBooks C.36 anchor `[rc] 00 D5 0B` (with a
/// trailer row count of 0) so its keystream is confirmed.
fn e_page(mut plain: Vec<u8>, pn: u64) -> Vec<u8> {
    plain[0xF00..0xF04].copy_from_slice(&[0x00, 0x00, 0xD5, 0x0B]);
    encode(&plain, pn, b'E', [0; 8])
}

/// AP-encode `plain` as page `pn` of type `ty` with per-sector `steps`,
/// then write the plaintext trailer and CRC.
fn encode(plain: &[u8], pn: u64, ty: u8, steps: [u8; 8]) -> Vec<u8> {
    let bias = ((pn % 16) as u8) / 2 * 4;
    let mut raw = plain.to_vec();
    for (i, b) in raw[..DATA_END].iter_mut().enumerate() {
        let si = i / 512;
        let base = BV
            .wrapping_add(pn as u8)
            .wrapping_add(si as u8)
            .wrapping_sub(bias);
        let idx = (i % 512) as u8;
        *b = b
            .wrapping_add(base)
            .wrapping_add(idx.wrapping_mul(steps[si]));
    }
    raw[DATA_END..].fill(0);
    raw[0xFF2] = ty;
    raw[0xFF4..0xFF8].copy_from_slice(&(pn as u32 + 1).to_le_bytes());
    seal(&mut raw);
    raw
}

fn seal(p: &mut [u8]) {
    let crc = crc32fast::hash(&p[..0xFFC]);
    p[0xFFC..].copy_from_slice(&crc.to_le_bytes());
}

/// Owner ids of the fixture's tables.
const HEADER_TABLE: u32 = 3001;
const LINE_TABLE: u32 = 3002;
const JOURNAL_TABLE: u32 = 3003;
const BILL_TABLE: u32 = 3004;
const AUDIT_TABLE: u32 = 3005;

/// The table id in the prefix of the `SYSTABLE` row tagged at `at`.
fn put_owner_id(p: &mut [u8], at: usize, id: u32) {
    p[at - 30..at - 26].copy_from_slice(&id.to_le_bytes());
}

/// The page header of row page `pn`, in sector 0 and stored rotated: it starts
/// 101 bytes into the sector.
fn put_page_header(p: &mut [u8], pn: u32, owner: u32) {
    p[101..105].copy_from_slice(&pn.to_le_bytes());
    p[101 + 16] = 0x04;
    p[101 + 24..101 + 28].copy_from_slice(&owner.to_le_bytes());
}

fn put_systable_row(p: &mut [u8], at: usize, tid: u32, name: &str, root: u32, last: u32) {
    p[at] = 0x05;
    p[at + 4..at + 8].copy_from_slice(&tid.to_le_bytes());
    p[at + 12..at + 16].copy_from_slice(&[0xB1, 0x0D, 0x19, 0x0D]);
    p[at + 20] = name.len() as u8;
    let name_end = at + 21 + name.len();
    p[at + 21..name_end].copy_from_slice(name.as_bytes());
    p[name_end + 6] = 12; // col_count
    p[name_end + 34..name_end + 38].copy_from_slice(&root.to_le_bytes());
    p[name_end + 50..name_end + 54].copy_from_slice(&last.to_le_bytes());
}

fn put_header(p: &mut [u8], at: usize, id: &str, counter: u32) {
    p[at..at + 3].copy_from_slice(&[0x0E, 0x00, 0x10]);
    p[at + 3..at + 19].copy_from_slice(id.as_bytes());
    p[at + 19..at + 23].copy_from_slice(&SA_DAY.to_le_bytes());
    p[at + 23..at + 27].copy_from_slice(&counter.to_le_bytes());
}

fn put_lineitem(p: &mut [u8], at: usize, parent: &str, item: &[u8; 16], amount: [u8; 4]) {
    p[at - 19..at - 16].copy_from_slice(&[0x04, 0x00, 0x10]);
    p[at - 16..at].copy_from_slice(item);
    p[at + 4] = 0x10;
    p[at + 5..at + 21].copy_from_slice(parent.as_bytes());
    p[at + 21..at + 25].copy_from_slice(&[0x00, 0x00, 0x80, 0x3F]);
    p[at + 25..at + 29].copy_from_slice(&amount);
    p[at + 33..at + 37].copy_from_slice(&SA_DAY.to_le_bytes());
    p[at + 37..at + 41].copy_from_slice(&7u32.to_le_bytes());
}

/// A QBB backup in the layout `Reader::open` reads: a compound file with a
/// `Compression_Header` stream (`header`) and a `file_COMPANY_FILE` stream
/// holding `company` as zlib data. `None` leaves that stream out.
pub fn synthetic_qbb(header: Option<&[u8]>, company: Option<&[u8]>) -> Vec<u8> {
    use std::io::{Cursor, Write};

    let mut backup = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    if let Some(header) = header {
        backup
            .create_stream("/Compression_Header")
            .unwrap()
            .write_all(header)
            .unwrap();
    }
    if let Some(company) = company {
        let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        zlib.write_all(company).unwrap();
        backup
            .create_stream("/file_COMPANY_FILE")
            .unwrap()
            .write_all(&zlib.finish().unwrap())
            .unwrap();
    }
    backup.flush().unwrap();
    backup.into_inner().into_inner()
}

/// The `Compression_Header` content of a supported backup.
pub const QBB_HEADER: &[u8] = b"Compression_Format=Deflate_ZLIB;Version=1.2.3;";
