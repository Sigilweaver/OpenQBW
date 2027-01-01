---
title: Introduction
sidebar_label: Intro
slug: /
---

# OpenQBW

**Pure-Rust reader and open specification for Intuit QuickBooks
Desktop `.QBW` company files.**

OpenQBW is a clean-room project. It is derived from observation of
the on-disk bytes of `.QBW` files and from public documentation
of the underlying database engine. It ships with no Intuit or SAP
code or binaries.

## Why

Intuit has announced end-of-life dates for QuickBooks Desktop.
Companies that have kept books in QuickBooks Desktop for decades
need a way to migrate that data to other accounting products, or
just to preserve it in an open format, **without** depending on
the QuickBooks Desktop application continuing to install and run.

OpenQBW reads the `.QBW` file directly and exports to CSV, SQLite,
or IIF.

## What you can do today

OpenQBW is a limited reader for now. It returns the table catalog and
audit-trail records. It does not return your ledger: do not total or import
these records as books.

- Open a `.QBW` file with no QuickBooks installed.
- Enumerate user tables via the `SYSTABLE` catalog.
- Parse `SYSCOLUMN`, `SYSINDEX`, `SYSOBJECT`.
- Extract line items and transaction headers. On the files checked these are
  audit history (`abmc_audit_*` tables), including earlier versions of
  transactions. The current transaction tables are not decoded.
- Export to CSV, SQLite, or Intuit's own IIF interchange format.

Line items carry their numeric value field as an exact decimal. That
the value is the line's amount is not established. `source_table` is the table
that owns the record's page.

## How it stacks

```
.QBW file
   |
   v
 OpenQBW                 (QuickBooks catalog, audit-trail records, export)
   |
   v
 OpenSQLAnywhere         (SA17 page store + AP deobfuscation primitive)
```

`OpenSQLAnywhere` is the companion project; see
[https://sigilweaver.app/opensqlanywhere/docs/](https://sigilweaver.app/opensqlanywhere/docs/).

## Get started

- [Install](./install.md)
- [CLI quickstart](./quickstart-cli.md)
- [Rust quickstart](./quickstart-rust.md)
- [Python quickstart](./quickstart-python.md)
- [Migration guide](./migration-guide.md) - the recommended path
  for accountants and end users
