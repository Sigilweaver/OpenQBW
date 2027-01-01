//! `SYSCOLUMN` catalog row parser.
//!
//! Each `SYSCOLUMN` row stores one column definition. On Rock Castle the
//! body has the layout:
//!
//! ```text
//! <name_len u8> <name>
//! [<default_len u8> <default>]?           -- optional, may be absent
//! 01 52 00 01 00 00 00 00                  -- 8-byte fixed tag
//! <row_id u32 LE>                          -- per-row id (ignored)
//! <owner_object_id u32 LE>                 -- SA17 table id; bridged to
//!                                          --   a table name via the
//!                                          --   SYSTABLE row prefix
//!                                          --   (see [`crate::owner_bridge`]).
//! <column_id u32 LE>                       -- ordinal within the table
//! <nulls_flag u8> <pad u8>
//! 01 <domain_char u8> <width u8>
//! ```
//!
//! The leading name is recovered by walking backwards from the tag and
//! trying name lengths 3..=40, optionally peeling a trailing default-value
//! length-prefixed string. The first match whose declared length byte sits
//! immediately before a printable identifier wins.
//!
//! Owners are bridged to user-visible table names through the table-id
//! back-reference in the `SYSTABLE` row prefix (see
//! [`crate::owner_bridge`]), falling back to the `SYSOBJECT` catalog
//! scan ([`crate::sysobject`]) for owners it does not cover.
//! The earlier attempt to join [`SysColumn::owner_object_id`]
//! against [`crate::SysTableEntry::data_root_page`] was wrong: the two
//! are independent integer namespaces.

use std::collections::{BTreeMap, BTreeSet};

use opensqlany::{ApModel, Page, PageStore, ReadOptions as SaReadOptions, SlottedPage};

use crate::error::Result;
use crate::owner_bridge::BridgeSource;
use crate::scan::{ReadOptions, RecordFlag, Scan, Warning, WarningKind, for_each_extent_page};

/// Fixed 8-byte anchor that precedes the numeric portion of every
/// `SYSCOLUMN` row body.
pub const SYSCOLUMN_TAG: [u8; 8] = [0x01, 0x52, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00];

const PAGE_DATA_END: usize = 0xFF0;
const NAME_LEN_MIN: usize = 1;
const NAME_LEN_MAX: usize = 40;
/// Largest byte gap tried between the column name and the [`SYSCOLUMN_TAG`].
/// A peel of `p > 0` skips a default value stored as a length byte `p - 1`
/// followed by `p - 1` characters; peel 0 means no default.
const MAX_PEEL: usize = 33;

/// Counts of what a `SYSCOLUMN` scan saw, so rows that were not turned into
/// columns are visible instead of silently absent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SyscolumnStats {
    /// Row tags found in live rows with room for a whole column row.
    pub tags_seen: usize,
    /// Tags that became a [`SysColumn`].
    pub rows_parsed: usize,
    /// Tags with no identifier before them under any layout.
    pub rows_no_name: usize,
    /// Tags where two layouts gave different names, so none was chosen.
    pub rows_ambiguous_name: usize,
    /// Tags whose fields after the tag did not have the expected shape.
    pub rows_bad_layout: usize,
    /// `E` pages skipped because no slot directory could be read.
    pub pages_without_directory: usize,
    /// `E` pages skipped because the page prelude did not confirm the slot
    /// directory found on them, so row boundaries are unknown.
    pub pages_unconfirmed_directory: usize,
    /// Row tags on the pages counted in the two fields above. Their rows are
    /// not read.
    pub tags_on_skipped_pages: usize,
    /// Row tags on a page with a slot directory that lie outside every live
    /// row, or run past the end of one. Their rows are not read.
    pub tags_outside_rows: usize,
    /// Row tags too close to the end of their live row for the fields that
    /// follow a tag. Their rows are not read.
    pub tags_cut_by_row_end: usize,
}

/// One parsed `SYSCOLUMN` row.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SysColumn {
    /// Column name (ASCII identifier).
    pub name: String,
    /// SA17 table id. Bridged to a table name via the `SYSTABLE` row
    /// prefix (see `owner_bridge`).
    pub owner_object_id: u32,
    /// Ordinal position of this column inside its owning table.
    pub column_id: u32,
    /// Nullability/flags byte (semantics not yet established).
    pub nulls_flag: u8,
    /// Single-character SA17 domain code (e.g. `N` = unsigned int, `Y` =
    /// signed/varchar). Other codes are surfaced verbatim for diagnostics.
    pub domain_char: u8,
    /// Declared column width / precision byte (units depend on `domain_char`).
    pub width: u8,
    /// Page on which this row was found.
    pub page_number: u64,
    /// Byte offset of the tag within the decoded page body.
    pub tag_offset: usize,
    /// Reasons this record deserves less trust. Empty when no check flagged it.
    pub flags: Vec<RecordFlag>,
}

/// Outcome of looking for the column name before a tag.
#[derive(Debug, PartialEq, Eq)]
enum NameMatch {
    None,
    One(String),
    Ambiguous,
}

/// Walk back from `tag_pos` and look for a length-prefixed ASCII identifier
/// that ends before the tag, optionally followed by a default-value
/// length-prefixed string. Every layout is tried; the default's length byte
/// must agree with the gap. Two different names are `Ambiguous`.
fn find_name_before(body: &[u8], tag_pos: usize) -> NameMatch {
    let mut found: Option<String> = None;
    for peel in 0..=MAX_PEEL {
        if tag_pos < peel + NAME_LEN_MIN + 1 {
            break;
        }
        if peel > 0 && body[tag_pos - peel] as usize != peel - 1 {
            continue;
        }
        let inner = tag_pos - peel;
        for name_len in NAME_LEN_MIN..=NAME_LEN_MAX {
            if inner < name_len + 1 {
                continue;
            }
            let len_off = inner - name_len - 1;
            if body[len_off] as usize != name_len {
                continue;
            }
            let s = &body[len_off + 1..len_off + 1 + name_len];
            if !s.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_') {
                continue;
            }
            if !(s[0].is_ascii_alphabetic() || s[0] == b'_') {
                continue;
            }
            let name: String = s.iter().map(|&b| b as char).collect();
            match &found {
                None => found = Some(name),
                Some(prev) if *prev != name => return NameMatch::Ambiguous,
                Some(_) => {}
            }
        }
    }
    found.map_or(NameMatch::None, NameMatch::One)
}

/// Parse all `SYSCOLUMN` rows out of a single slotted-page row body.
fn parse_rows_in_body(body: &[u8], pn: u64, out: &mut Vec<SysColumn>, stats: &mut SyscolumnStats) {
    let n = body.len();
    // A tag this close to the end of the row has no room for its fields.
    stats.tags_cut_by_row_end += count_tags(&body[n.saturating_sub(SYSCOLUMN_TAG.len() + 16)..]);
    if n < SYSCOLUMN_TAG.len() + 17 {
        return;
    }
    let mut i = 0usize;
    while i + SYSCOLUMN_TAG.len() + 17 <= n {
        if body[i..i + SYSCOLUMN_TAG.len()] != SYSCOLUMN_TAG {
            i += 1;
            continue;
        }
        stats.tags_seen += 1;
        let name = match find_name_before(body, i) {
            NameMatch::One(name) => name,
            NameMatch::None => {
                stats.rows_no_name += 1;
                i += SYSCOLUMN_TAG.len();
                continue;
            }
            NameMatch::Ambiguous => {
                stats.rows_ambiguous_name += 1;
                i += SYSCOLUMN_TAG.len();
                continue;
            }
        };
        let p = i + SYSCOLUMN_TAG.len() + 4;
        if p + 9 > n {
            stats.rows_bad_layout += 1;
            break;
        }
        let owner = u32::from_le_bytes([body[p], body[p + 1], body[p + 2], body[p + 3]]);
        let col_id = u32::from_le_bytes([body[p + 4], body[p + 5], body[p + 6], body[p + 7]]);
        let nulls_flag = body[p + 8];
        if body[p + 10] != 0x01 {
            stats.rows_bad_layout += 1;
            i += SYSCOLUMN_TAG.len();
            continue;
        }
        let domain_char = body[p + 11];
        let width = body[p + 12];
        if !domain_char.is_ascii_alphabetic() {
            stats.rows_bad_layout += 1;
            i += SYSCOLUMN_TAG.len();
            continue;
        }
        stats.rows_parsed += 1;
        out.push(SysColumn {
            name,
            owner_object_id: owner,
            column_id: col_id,
            nulls_flag,
            domain_char,
            width,
            page_number: pn,
            tag_offset: i,
            flags: Vec::new(),
        });
        i += SYSCOLUMN_TAG.len();
    }
}

/// [`SYSCOLUMN_TAG`]s wholly inside `bytes`.
fn count_tags(bytes: &[u8]) -> usize {
    bytes
        .windows(SYSCOLUMN_TAG.len())
        .filter(|w| *w == SYSCOLUMN_TAG)
        .count()
}

/// Scan every slotted-page row body on a single decoded page for
/// `SYSCOLUMN` rows.
pub fn scan_page(plain: &[u8], pn: u64, out: &mut Vec<SysColumn>, stats: &mut SyscolumnStats) {
    // A page whose directory the parser cannot confirm is counted; its rows
    // are not read.
    let tags = count_tags(&plain[..plain.len().min(PAGE_DATA_END)]);
    let sp = match Page::from_bytes(pn, plain)
        .and_then(|page| SlottedPage::parse(page, &SaReadOptions::strict()))
    {
        Ok(sp) if sp.directory().is_some() => sp,
        Ok(_) => {
            stats.pages_without_directory += 1;
            stats.tags_on_skipped_pages += tags;
            return;
        }
        Err(_) => {
            stats.pages_unconfirmed_directory += 1;
            stats.tags_on_skipped_pages += tags;
            return;
        }
    };
    let mut in_rows = 0;
    for row in sp.rows() {
        in_rows += count_tags(row.bytes());
        parse_rows_in_body(row.bytes(), pn, out, stats);
    }
    stats.tags_outside_rows += tags.saturating_sub(in_rows);
}

/// Recover every `SYSCOLUMN` row from `store` together with counts of the
/// rows and pages that did not yield a column. Pages that fail to decode are
/// rejected per `options`.
pub(crate) fn scan_syscolumns(
    store: &PageStore,
    model: &ApModel,
    options: &ReadOptions,
) -> Result<(Scan<SysColumn>, SyscolumnStats)> {
    let mut scan = Scan::default();
    let mut stats = SyscolumnStats::default();
    for_each_extent_page(
        store,
        model,
        options,
        &mut scan,
        |_| true,
        |decoded, scan| {
            let before = scan.items.len();
            scan_page(decoded.bytes(), decoded.pn(), &mut scan.items, &mut stats);
            for c in &mut scan.items[before..] {
                // The name sits before the tag; the fields after it.
                let start = c.tag_offset.saturating_sub(MAX_PEEL + NAME_LEN_MAX + 1);
                let end = (c.tag_offset + SYSCOLUMN_TAG.len() + 16).min(0xFF0);
                c.flags.extend(decoded.flags_for(start..end));
            }
            Ok(())
        },
    )?;
    if stats.pages_unconfirmed_directory > 0 {
        scan.warnings
            .push(Warning::new(WarningKind::UnconfirmedDirectoryPages {
                pages: stats.pages_unconfirmed_directory as u64,
            }));
    }
    Ok((scan, stats))
}

/// Deduplicate `SYSCOLUMN` rows by `(owner_object_id, column_id, name)`
/// and return them ordered by `(owner_object_id, column_id)`.
pub(crate) fn collect_unique(
    store: &PageStore,
    model: &ApModel,
    options: &ReadOptions,
) -> Result<Scan<SysColumn>> {
    let (scan, _) = scan_syscolumns(store, model, options)?;
    Ok(scan.map_items(|items| {
        let mut uniq: BTreeMap<(u32, u32, String), SysColumn> = BTreeMap::new();
        for c in items {
            uniq.entry((c.owner_object_id, c.column_id, c.name.clone()))
                .or_insert(c);
        }
        uniq.into_values().collect()
    }))
}

/// Largest `column_id` treated as a real ordinal rather than the
/// residue of a mis-parsed row.
const MAX_PLAUSIBLE_COLUMN_ID: u32 = 4096;

/// Everything `recover_schema` learned while looking a table up, so a
/// caller can explain a miss instead of reporting a bare "not found"
/// (openqbw#19).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SchemaRecovery {
    /// Table that was asked for.
    pub table: String,
    /// Whether the `SYSTABLE` catalog lists that name at all.
    pub in_catalog: bool,
    /// `SysTableEntry::table_id` of the first catalog row for the name.
    pub catalog_table_id: Option<u32>,
    /// Total `SYSCOLUMN` rows recovered from the file.
    pub syscolumn_rows: usize,
    /// Distinct `owner_object_id` values among those rows.
    pub distinct_owners: usize,
    /// Owner the table was bridged to, if any.
    pub owner: Option<u32>,
    /// How that owner was bridged.
    pub source: Option<BridgeSource>,
    /// Back-reference distance calibrated for this file.
    pub backref_distance: Option<usize>,
    /// Distinct table names the bridge covers.
    pub bridged_tables: usize,
    /// Owners bridged by the `SYSTABLE` back-reference.
    pub from_backref: usize,
    /// Owners bridged by the `SYSOBJECT` scan.
    pub from_sysobject: usize,
    /// The table's columns, ordered by `column_id`. Empty when the table
    /// could not be bridged to an owner.
    pub columns: Vec<SysColumn>,
    /// Owners the table name resolved to. More than one means the choice
    /// of `owner` (most columns, then lowest id) was a tie-break.
    pub candidate_owners: Vec<u32>,
    /// Column count the `SYSTABLE` row declares, when parsed.
    pub catalog_col_count: Option<u8>,
    /// What the `SYSCOLUMN` scan saw and could not turn into columns.
    pub scan_stats: SyscolumnStats,
    /// Pages a lenient read skipped because they failed to decode.
    pub pages_rejected: usize,
    /// Run-level warnings from the scans the lookup made.
    pub warnings: Vec<Warning>,
}

impl SchemaRecovery {
    /// Columns whose `column_id` is a plausible ordinal. A mis-parsed
    /// row can carry a wild id (`786432` has been seen on
    /// `B22_Sample.qbw`), which would otherwise swamp the gap report.
    pub fn plausible_columns(&self) -> impl DoubleEndedIterator<Item = &SysColumn> {
        self.columns
            .iter()
            .filter(|c| c.column_id > 0 && c.column_id <= MAX_PLAUSIBLE_COLUMN_ID)
    }

    /// Number of recovered rows whose `column_id` is not a plausible
    /// ordinal, i.e. rows this file decoded badly.
    pub fn implausible_column_ids(&self) -> usize {
        self.columns.len() - self.plausible_columns().count()
    }

    /// Lowest and highest plausible `column_id` recovered, if any.
    pub fn column_id_range(&self) -> Option<(u32, u32)> {
        let first = self.plausible_columns().next()?.column_id;
        let last = self.plausible_columns().next_back()?.column_id;
        Some((first, last))
    }

    /// How many `column_id`s inside [`Self::column_id_range`] have no
    /// recovered row, i.e. how many of the table's `SYSCOLUMN` rows are
    /// still missing.
    pub fn missing_column_ids(&self) -> usize {
        match self.column_id_range() {
            Some((first, last)) => {
                // Different recovered names can share an ordinal. Count each
                // occupied position once, rather than subtracting row count.
                let recovered_ids: BTreeSet<u32> =
                    self.plausible_columns().map(|c| c.column_id).collect();
                (last - first) as usize + 1 - recovered_ids.len()
            }
            None => 0,
        }
    }

    /// How many columns the `SYSTABLE` row declares beyond the distinct
    /// ordinals recovered. `None` when the catalog count is unknown;
    /// `Some(0)` when the schema is complete by count. Unlike
    /// [`Self::missing_column_ids`] this also sees missing leading and
    /// trailing columns.
    pub fn columns_short_of_catalog(&self) -> Option<usize> {
        let expected = self.catalog_col_count? as usize;
        let recovered: BTreeSet<u32> = self.plausible_columns().map(|c| c.column_id).collect();
        Some(expected.saturating_sub(recovered.len()))
    }

    /// `true` when the recovered `column_id`s have holes.
    pub fn has_column_gaps(&self) -> bool {
        self.missing_column_ids() > 0
    }
}

/// Look a table's columns up, reporting what the lookup found on the way.
///
/// Owners are bridged to table names by the `SYSTABLE` back-reference
/// ([`crate::owner_bridge`]), falling back to the whole-file `SYSOBJECT`
/// name scan ([`crate::sysobject`]) only when the back-reference does not
/// resolve the requested table - the fallback costs a full pass over the
/// file and, on the files measured so far, adds little the
/// back-reference has not already covered.
///
/// Pages that fail to decode are rejected per `options` and counted in
/// [`SchemaRecovery::pages_rejected`].
pub(crate) fn recover_schema(
    store: &PageStore,
    model: &ApModel,
    table_name: &str,
    options: &ReadOptions,
) -> Result<SchemaRecovery> {
    let (column_scan, scan_stats) = scan_syscolumns(store, model, options)?;
    let table_scan = crate::systable::scan_systable(store, model, options)?;
    let pages_rejected = column_scan.rejected.len() + table_scan.rejected.len();
    let mut warnings = column_scan.warnings;
    warnings.extend(table_scan.warnings);
    let columns = column_scan.items;
    let tables = table_scan.items;

    let catalog_row = tables.iter().find(|t| t.name == table_name);
    let mut out = SchemaRecovery {
        table: table_name.to_string(),
        in_catalog: catalog_row.is_some(),
        catalog_table_id: catalog_row.map(|t| t.table_id),
        syscolumn_rows: columns.len(),
        distinct_owners: columns
            .iter()
            .map(|c| c.owner_object_id)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        owner: None,
        source: None,
        backref_distance: None,
        bridged_tables: 0,
        from_backref: 0,
        from_sysobject: 0,
        columns: Vec::new(),
        candidate_owners: Vec::new(),
        catalog_col_count: catalog_row.and_then(|t| t.col_count),
        scan_stats,
        pages_rejected,
        warnings,
    };

    let mut bridge =
        crate::owner_bridge::bridge_owners_via_backref(store, model, &columns, &tables, options)?;
    if bridge.owners_for(table_name).is_empty() {
        crate::owner_bridge::extend_with_sysobject(
            &mut bridge,
            store,
            model,
            &columns,
            &tables,
            options,
        )?;
    }
    out.pages_rejected += bridge.pages_rejected;
    out.backref_distance = bridge.backref_distance;
    out.bridged_tables = bridge.tables();
    out.from_backref = bridge.from_backref;
    out.from_sysobject = bridge.from_sysobject;

    out.candidate_owners = bridge.owners_for(table_name);
    // A name can attract more than one owner; take the owner with the
    // most recovered columns, lowest id first for determinism.
    let Some(owner) = bridge
        .owners_for(table_name)
        .into_iter()
        .max_by_key(|owner| {
            let n = columns
                .iter()
                .filter(|c| c.owner_object_id == *owner)
                .map(|c| (c.column_id, c.name.as_str()))
                .collect::<std::collections::BTreeSet<_>>()
                .len();
            (n, std::cmp::Reverse(*owner))
        })
    else {
        return Ok(out);
    };
    out.owner = Some(owner);
    out.source = bridge.source_for(owner);

    let mut cols: Vec<SysColumn> = columns
        .into_iter()
        .filter(|c| c.owner_object_id == owner)
        .collect();
    cols.sort_by_key(|c| c.column_id);
    cols.dedup_by(|a, b| a.column_id == b.column_id && a.name == b.name);
    out.columns = cols;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a synthetic SYSCOLUMN row body:
    ///   <name_len><name>[<def_len><def>]<tag><row_id><owner><col_id>
    ///   <nulls><pad>01<domain><width>
    #[allow(clippy::too_many_arguments)]
    fn synth_row(
        name: &str,
        default: Option<&str>,
        row_id: u32,
        owner: u32,
        col_id: u32,
        nulls: u8,
        domain: u8,
        width: u8,
    ) -> Vec<u8> {
        let mut v = Vec::new();
        v.push(name.len() as u8);
        v.extend_from_slice(name.as_bytes());
        if let Some(d) = default {
            v.push(d.len() as u8);
            v.extend_from_slice(d.as_bytes());
        }
        v.extend_from_slice(&SYSCOLUMN_TAG);
        v.extend_from_slice(&row_id.to_le_bytes());
        v.extend_from_slice(&owner.to_le_bytes());
        v.extend_from_slice(&col_id.to_le_bytes());
        v.push(nulls);
        v.push(0x00);
        v.push(0x01);
        v.push(domain);
        v.push(width);
        v
    }

    #[test]
    fn parses_single_row_without_default() {
        let body = synth_row("account_id", None, 0x80000001, 3680, 1, 2, b'N', 4);
        let mut out = Vec::new();
        parse_rows_in_body(&body, 42, &mut out, &mut SyscolumnStats::default());
        assert_eq!(out.len(), 1);
        let c = &out[0];
        assert_eq!(c.name, "account_id");
        assert_eq!(c.owner_object_id, 3680);
        assert_eq!(c.column_id, 1);
        assert_eq!(c.nulls_flag, 2);
        assert_eq!(c.domain_char, b'N');
        assert_eq!(c.width, 4);
        assert_eq!(c.page_number, 42);
    }

    #[test]
    fn parses_multiple_rows_concatenated() {
        let mut body = synth_row("amount_amt", None, 1, 100, 7, 2, b'Y', 8);
        body.extend(synth_row("memo", None, 2, 100, 8, 1, b'Y', 64));
        let mut out = Vec::new();
        parse_rows_in_body(&body, 0, &mut out, &mut SyscolumnStats::default());
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].name, "amount_amt");
        assert_eq!(out[1].name, "memo");
        assert_eq!(out[1].width, 64);
    }

    #[test]
    fn handles_underscore_and_digits_in_name() {
        let body = synth_row("col_42_xy", None, 0, 5, 1, 0, b'N', 1);
        let mut out = Vec::new();
        parse_rows_in_body(&body, 0, &mut out, &mut SyscolumnStats::default());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "col_42_xy");
    }

    #[test]
    fn rejects_bad_marker() {
        let mut body = synth_row("good", None, 0, 1, 1, 0, b'N', 4);
        // Corrupt the 0x01 marker before domain.
        let mark = body.len() - 3;
        body[mark] = 0x00;
        let mut out = Vec::new();
        parse_rows_in_body(&body, 0, &mut out, &mut SyscolumnStats::default());
        assert!(out.is_empty());
    }

    #[test]
    fn rejects_non_alpha_domain() {
        let body = synth_row("col", None, 0, 1, 1, 0, 0xFF, 4);
        let mut out = Vec::new();
        parse_rows_in_body(&body, 0, &mut out, &mut SyscolumnStats::default());
        assert!(out.is_empty());
    }

    #[test]
    fn name_back_walk_skips_into_garbage_prefix() {
        // Garbage prefix followed by a valid row.
        let mut body = vec![0xAA, 0xBB, 0xCC, 0xDD];
        body.extend(synth_row("real_name", None, 0, 1, 1, 0, b'N', 4));
        let mut out = Vec::new();
        parse_rows_in_body(&body, 0, &mut out, &mut SyscolumnStats::default());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "real_name");
    }

    fn recovery_with_ids(ids: &[u32]) -> SchemaRecovery {
        SchemaRecovery {
            table: "abmc_invoice_header".into(),
            in_catalog: true,
            catalog_table_id: Some(5884),
            syscolumn_rows: 5419,
            distinct_owners: 679,
            owner: Some(3073),
            source: Some(BridgeSource::SysTableBackref),
            backref_distance: Some(30),
            bridged_tables: 422,
            from_backref: 421,
            from_sysobject: 0,
            candidate_owners: vec![3073],
            catalog_col_count: None,
            scan_stats: SyscolumnStats::default(),
            pages_rejected: 0,
            warnings: Vec::new(),
            columns: ids
                .iter()
                .map(|id| SysColumn {
                    name: format!("c{id}"),
                    owner_object_id: 3073,
                    column_id: *id,
                    nulls_flag: 0,
                    domain_char: b'N',
                    width: 4,
                    page_number: 710,
                    tag_offset: 0,
                    flags: Vec::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn contiguous_columns_report_no_gaps() {
        let r = recovery_with_ids(&[1, 2, 3, 4]);
        assert_eq!(r.column_id_range(), Some((1, 4)));
        assert_eq!(r.missing_column_ids(), 0);
        assert!(!r.has_column_gaps());
    }

    #[test]
    fn missing_leading_and_trailing_columns_are_seen_via_catalog_count() {
        let mut r = recovery_with_ids(&[3, 4, 5]);
        r.catalog_col_count = Some(6);
        // ids 3..=5 have no holes, but the catalog declares 6 columns.
        assert_eq!(r.missing_column_ids(), 0);
        assert_eq!(r.columns_short_of_catalog(), Some(3));
        r.catalog_col_count = None;
        assert_eq!(r.columns_short_of_catalog(), None);
    }

    #[test]
    fn holes_in_the_column_ids_are_counted() {
        let r = recovery_with_ids(&[1, 2, 5, 9]);
        assert_eq!(r.column_id_range(), Some((1, 9)));
        assert_eq!(r.missing_column_ids(), 5);
        assert!(r.has_column_gaps());
    }

    #[test]
    fn duplicate_ordinal_names_do_not_underflow_gap_count() {
        let mut r = recovery_with_ids(&[1, 1]);
        r.columns[1].name = "different_name".into();
        assert_eq!(r.column_id_range(), Some((1, 1)));
        assert_eq!(r.missing_column_ids(), 0);
        assert!(!r.has_column_gaps());
    }

    #[test]
    fn duplicate_ordinal_names_do_not_hide_a_missing_position() {
        let mut r = recovery_with_ids(&[1, 1, 3]);
        r.columns[1].name = "different_name".into();
        assert_eq!(r.column_id_range(), Some((1, 3)));
        assert_eq!(r.missing_column_ids(), 1);
        assert!(r.has_column_gaps());
    }

    #[test]
    fn a_wild_column_id_does_not_swamp_the_gap_report() {
        // Seen on B22_Sample.qbw: one mis-parsed row claims id 786432.
        let r = recovery_with_ids(&[1, 2, 3, 786_432]);
        assert_eq!(r.column_id_range(), Some((1, 3)));
        assert_eq!(r.missing_column_ids(), 0);
        assert_eq!(r.implausible_column_ids(), 1);
    }

    fn parse_one(name: &str, default: Option<&str>) -> (Vec<SysColumn>, SyscolumnStats) {
        let mut body = synth_row(name, default, 1, 77, 3, 0, b'N', 4);
        body.extend_from_slice(&[0u8; 8]);
        let mut out = Vec::new();
        let mut stats = SyscolumnStats::default();
        parse_rows_in_body(&body, 1, &mut out, &mut stats);
        (out, stats)
    }

    #[test]
    fn default_that_looks_like_a_name_is_ambiguous_not_a_wrong_name() {
        // `09 is_active 01 Y <tag>`: `Y` is a valid 1-char name for the
        // layout with no default, and `is_active` fits the layout with a
        // 1-char default. Neither is chosen; the row is counted.
        let (cols, stats) = parse_one("is_active", Some("Y"));
        assert!(cols.is_empty());
        assert_eq!((stats.tags_seen, stats.rows_ambiguous_name), (1, 1));
    }

    #[test]
    fn defaults_of_any_length_are_peeled() {
        // Digit-led defaults cannot be names, so the layout is unique.
        for d in ["0", "12", "12345", "0123456789", "01234567890123456"] {
            let (cols, stats) = parse_one("col_name", Some(d));
            assert_eq!(cols.len(), 1, "default {d:?}");
            assert_eq!(cols[0].name, "col_name", "default {d:?}");
            assert_eq!(stats.rows_ambiguous_name, 0);
        }
    }

    #[test]
    fn skipped_rows_are_counted() {
        // A tag with no identifier before it.
        let mut body = vec![0xEEu8; 16];
        body.extend_from_slice(&SYSCOLUMN_TAG);
        body.extend_from_slice(&[0u8; 32]);
        let mut out = Vec::new();
        let mut stats = SyscolumnStats::default();
        parse_rows_in_body(&body, 1, &mut out, &mut stats);
        assert!(out.is_empty());
        assert_eq!((stats.tags_seen, stats.rows_no_name), (1, 1));
    }

    #[test]
    fn tags_that_are_not_read_are_counted_by_cause() {
        // A confirmed directory with four live rows at 0xC00..0xF00.
        let mut page = vec![0u8; 4096];
        page[0xFC..0xFE].copy_from_slice(&4u16.to_le_bytes());
        for (k, off) in [0xF00u16, 0xE00, 0xD00, 0xC00].iter().enumerate() {
            page[0x100 + 2 * k..0x102 + 2 * k].copy_from_slice(&off.to_le_bytes());
        }
        page[PAGE_DATA_END] = 4;
        // One in free space, one at the very end of a row.
        page[0x800..0x808].copy_from_slice(&SYSCOLUMN_TAG);
        page[0xCF8..0xD00].copy_from_slice(&SYSCOLUMN_TAG);
        let mut stats = SyscolumnStats::default();
        scan_page(&page, 1, &mut Vec::new(), &mut stats);
        assert_eq!(stats.tags_outside_rows, 1);
        assert_eq!(stats.tags_cut_by_row_end, 1);
        assert_eq!((stats.tags_seen, stats.tags_on_skipped_pages), (0, 0));

        // The same bytes with no directory.
        page[0xFC..0x108].fill(0);
        page[PAGE_DATA_END] = 0;
        let mut stats = SyscolumnStats::default();
        scan_page(&page, 1, &mut Vec::new(), &mut stats);
        assert_eq!(stats.tags_on_skipped_pages, 2);
    }
}
