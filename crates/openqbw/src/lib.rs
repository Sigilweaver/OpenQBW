//! QuickBooks `.qbw` file reader.
//!
//! A limited reader: it returns the table catalog and audit-trail records. On
//! the files checked, [`Reader::line_items`] and [`Reader::transactions`] read
//! the `abmc_audit_*` tables. Those records are audit history, including
//! earlier versions of transactions, not a ledger; do not total them. The
//! current transaction tables are not decoded.
//!
//! The file is a QuickBooks company file, an SQL Anywhere 17 page store
//! read with the [`opensqlany`](https://crates.io/crates/opensqlany) crate.
//! No `opensqlany` type appears in this crate's API.
//!
//! ```no_run
//! use openqbw::{ReadOptions, Reader};
//!
//! let reader = Reader::open("mybooks.qbw", &ReadOptions::default())?;
//! let lines = reader.line_items()?;
//! for w in &lines.warnings {
//!     eprintln!("warning: {w}");
//! }
//! let decoded = lines.items.iter().filter(|li| li.value.is_some()).count();
//! println!("{} lines, {decoded} with a decoded value", lines.items.len());
//! # Ok::<(), openqbw::Error>(())
//! ```
//!
//! # Errors, options and flags
//!
//! Reads are strict by default: input the decoder cannot read with
//! confidence is an [`Error`]. [`ReadOptions`] carries a [`Leniency`] set;
//! [`Leniency::RECORDS`] skips undecodable records and lists them in
//! [`Scan::rejected`]. Records that were kept but deserve less trust carry
//! [`RecordFlag`]s, and conditions that apply to a whole read are
//! [`Warning`]s. [`Error`], [`WarningKind`], [`RecordFlag`] and the result
//! types are `#[non_exhaustive]`.
//!
//! [`diagnostics`] holds reverse-engineering cross-checks and is outside
//! semantic versioning.
//!
//! See `SPECIFICATION.md` for the reverse-engineered
//! record layouts and remaining gaps.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod attribution_content;
mod attribution_schema;
mod bv_recovery;
mod date;
mod decimal;
mod decode;
pub mod diagnostics;
mod error;
mod fkgraph;
mod lineitem;
mod nullability;
mod opaque;
mod open;
mod owner_bridge;
mod page_attribution;
mod page_owner;
mod qbb;
mod reader;
mod scan;
mod syscolumn;
mod sysindex;
mod sysobject;
mod systable;
mod transaction_header;

#[cfg(test)]
mod testutil;

pub use date::DateSource;
pub use decimal::Decimal;
pub use error::{BackupFailure, Error, ErrorKind, Result};
pub use lineitem::{LineItem, UndecodedReason};
pub use owner_bridge::BridgeSource;
pub use page_attribution::{AttributionGap, PageAttribution};
pub use reader::Reader;
pub use scan::{Leniency, ReadOptions, RecordFlag, Scan, Warning, WarningKind};
pub use syscolumn::{SchemaRecovery, SysColumn, SyscolumnStats};
pub use sysindex::SysIndexEntry;
pub use systable::SysTableEntry;
pub use transaction_header::TransactionHeader;
