//! The table a row page belongs to, read from the page's own header.
//!
//! Sector 0 of a page is stored rotated within its 512 bytes. The page header
//! starts where the page number (u32 LE) is and wraps round. In it, byte 16 is
//! `0x04` on a row page and the u32 at offset 24 is the owner table id. The
//! owner layout is from SmithJesko's qbw2012-re, `scripts/page11.py`
//! (Apache-2.0, commit 9ee795b); the rotation and header frame were first
//! described by pete-green in opensqlanywhere#16.
//!
//! The owner id is the one in the `SYSTABLE` row prefix
//! (`SPECIFICATION.md` section 5.1), which gives the table's name. The
//! `SYSTABLE` row of the audit trail is often not recovered, so its id is also
//! read from two other catalog rows that spell out its name (section 5.4).

use std::collections::BTreeMap;

use opensqlany::SECTOR_SIZE;

use crate::decode::DecodedPage;
use crate::owner_bridge::DEFAULT_BACKREF_DISTANCE;
use crate::systable::SysTableEntry;

/// `source_table` of a transaction header whose owner cannot be read. No
/// table has this name.
pub(crate) const UNKNOWN_SOURCE_TABLE: &str = "unknown";

/// The audit trail of transaction lines.
const AUDIT_LINE_TABLE: &str = "abmc_audit_lineitem";

/// Catalog rows that name [`AUDIT_LINE_TABLE`]: the text that starts at the
/// name, and how far before it the table id sits. The first is an index row,
/// the second a constraint definition.
const AUDIT_LINE_ROWS: [(&[u8], usize); 2] = [
    (b"abmc_audit_lineitem_audit_header_abm_id", 29),
    (b"abmc_audit_lineitem UNIQUE (", 25),
];

/// Where a page body ends and the page trailer starts.
const PAGE_DATA_END: usize = 0xFF0;

/// Header byte 16 of a row page.
const ROW_PAGE: u8 = 0x04;

/// The owner id in the header of page `pn`, from its decoded bytes.
///
/// `None` when no rotation of sector 0 starts with the page number and has the
/// row-page byte, or when two such rotations give different owners.
fn owner_id(pn: u64, plain_page: &[u8]) -> Option<u32> {
    let (Ok(pn), Some(stored)) = (u32::try_from(pn), plain_page.first_chunk::<SECTOR_SIZE>())
    else {
        return None;
    };
    let pn = pn.to_le_bytes();
    let mut found = None;
    for start in 0..SECTOR_SIZE {
        let at = |i: usize| stored[(start + i) % SECTOR_SIZE];
        if (0..pn.len()).any(|i| at(i) != pn[i]) || at(16) != ROW_PAGE {
            continue;
        }
        let owner = u32::from_le_bytes([at(24), at(25), at(26), at(27)]);
        if found.is_some_and(|f| f != owner) {
            return None;
        }
        found = Some(owner);
    }
    found
}

/// Owner id to table name.
#[derive(Debug, Default)]
pub(crate) struct OwnerTables {
    /// `None` for an id that `SYSTABLE` rows give to more than one name.
    names: BTreeMap<u32, Option<String>>,
}

impl OwnerTables {
    /// Take the table ids on one decoded page: from the prefix of each
    /// `SYSTABLE` row in `rows`, [`DEFAULT_BACKREF_DISTANCE`] bytes before the
    /// row tag, and from the rows that name the audit trail.
    pub(crate) fn add_page(&mut self, page: &DecodedPage, rows: &[SysTableEntry]) {
        let body = &page.bytes()[..page.bytes().len().min(PAGE_DATA_END)];
        // A row too close to the page start has no id to read; its table's
        // pages then have no known owner.
        let id_before = |at: usize, distance: usize| {
            at.checked_sub(distance)
                .and_then(|at| body.get(at..))
                .and_then(|b| b.first_chunk::<4>())
                .map(|&id| u32::from_le_bytes(id))
        };
        for row in rows {
            if let Some(id) = id_before(row.row_offset, DEFAULT_BACKREF_DISTANCE) {
                self.insert(id, &row.name);
            }
        }
        for (text, distance) in AUDIT_LINE_ROWS {
            for (at, _) in body
                .windows(text.len())
                .enumerate()
                .filter(|(_, w)| *w == text)
            {
                if let Some(id) = id_before(at, distance) {
                    self.insert(id, AUDIT_LINE_TABLE);
                }
            }
        }
    }

    fn insert(&mut self, id: u32, name: &str) {
        if id == 0 {
            return;
        }
        let held = self
            .names
            .entry(id)
            .or_insert_with(|| Some(name.to_owned()));
        if held.as_deref() != Some(name) {
            *held = None;
        }
    }

    /// The name of the table that owns `page`, when its header can be read and
    /// the catalog gives the id exactly one name.
    pub(crate) fn table_of(&self, page: &DecodedPage) -> Option<&str> {
        let id = owner_id(page.pn(), page.bytes())?;
        self.names.get(&id)?.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page whose sector 0 holds a header for `pn` and `owner`, stored
    /// starting at offset `start`.
    fn page(pn: u32, owner: u32, start: usize) -> Vec<u8> {
        let mut sector = [0u8; SECTOR_SIZE];
        sector[..4].copy_from_slice(&pn.to_le_bytes());
        sector[16] = ROW_PAGE;
        sector[24..28].copy_from_slice(&owner.to_le_bytes());
        sector.rotate_right(start);
        let mut page = vec![0u8; 4096];
        page[..SECTOR_SIZE].copy_from_slice(&sector);
        page
    }

    #[test]
    fn owner_is_read_at_any_rotation() {
        for start in [0, 1, 101, 490, 511] {
            assert_eq!(owner_id(77, &page(77, 3029, start)), Some(3029), "{start}");
        }
    }

    #[test]
    fn owner_needs_the_page_number_and_the_row_page_byte() {
        assert_eq!(owner_id(78, &page(77, 3029, 101)), None);
        let mut other_kind = page(77, 3029, 101);
        other_kind[101 + 16] = 0x03;
        assert_eq!(owner_id(77, &other_kind), None);
        assert_eq!(owner_id(77, &page(77, 3029, 101)[..100]), None);
        assert_eq!(owner_id(1 << 32, &page(77, 3029, 101)), None);
    }

    #[test]
    fn two_headers_that_disagree_give_no_owner() {
        let mut p = page(77, 3029, 0);
        p[200..228].copy_from_slice(&page(77, 3030, 0)[..28]);
        assert_eq!(owner_id(77, &p), None);
        p[200..228].copy_from_slice(&page(77, 3029, 0)[..28]);
        assert_eq!(owner_id(77, &p), Some(3029));
    }

    #[test]
    fn ids_come_from_table_rows_and_audit_trail_rows() {
        let mut p = vec![0u8; 4096];
        p[170..174].copy_from_slice(&7u32.to_le_bytes());
        for ((text, distance), (at, id)) in AUDIT_LINE_ROWS
            .into_iter()
            .zip([(400, 3029u32), (600, 3035)])
        {
            p[at..at + text.len()].copy_from_slice(text);
            p[at - distance..at - distance + 4].copy_from_slice(&id.to_le_bytes());
        }
        let row = |row_offset| SysTableEntry {
            table_id: 1,
            name: "abmc_x".to_owned(),
            magic: [0; 4],
            col_count: None,
            data_root_page: None,
            last_page: None,
            page_number: 9,
            row_offset,
            flags: Vec::new(),
        };
        let mut t = OwnerTables::default();
        t.add_page(
            &DecodedPage::from_plain(9, p),
            &[row(170 + DEFAULT_BACKREF_DISTANCE), row(3)],
        );
        assert_eq!(
            t.names.iter().collect::<Vec<_>>(),
            [
                (&7, &Some("abmc_x".to_owned())),
                (&3029, &Some(AUDIT_LINE_TABLE.to_owned())),
                (&3035, &Some(AUDIT_LINE_TABLE.to_owned())),
            ]
        );
    }

    #[test]
    fn an_id_with_two_names_names_nothing() {
        let mut t = OwnerTables::default();
        t.insert(0, "zero");
        t.insert(5, "a");
        t.insert(5, "a");
        t.insert(6, "b");
        t.insert(6, "c");
        let name = |id| t.table_of(&DecodedPage::from_plain(9, page(9, id, 33)));
        assert_eq!(name(0), None);
        assert_eq!(name(5), Some("a"));
        assert_eq!(name(6), None);
        assert_eq!(name(7), None);
    }
}
