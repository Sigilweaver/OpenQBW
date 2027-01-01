---
title: Rust quickstart
sidebar_label: Rust quickstart
---

# Rust quickstart

```toml
[dependencies]
openqbw = "0.2"
```

```rust,no_run
use openqbw::{ReadOptions, Reader};

fn main() -> Result<(), openqbw::Error> {
    // Strict is the default (`ReadOptions::default()`) and stops at the first
    // record it cannot decode. Real files often need `ReadOptions::lenient()`,
    // which skips those records and lists them in `rejected`.
    let reader = Reader::open("Company.QBW", &ReadOptions::lenient())?;

    for table in &reader.catalog().items {
        println!("{:>6}  {}", table.table_id, table.name);
    }

    let lines = reader.line_items()?;
    for w in &lines.warnings {
        eprintln!("warning: {w}");
    }
    for e in &lines.rejected {
        eprintln!("skipped: {e}");
    }

    // These are audit-history lines, not a ledger: do not total them.
    // `value` is an exact `Decimal`; `None` means it was not decoded, not zero.
    let undecoded = lines.items.iter().filter(|li| li.value.is_none()).count();
    println!("{} lines, {undecoded} not decoded", lines.items.len());

    Ok(())
}
```

`Reader::open` checks the file's magic, version and page checksums, decodes
the pages (opensqlany removes the additive-progression obfuscation), and reads
the `SYSTABLE` catalog. `line_items()`, `transactions()`, `indexes()`,
`columns()` and `schema(table)` read from it.

Reads are strict with `ReadOptions::default()`: a record the decoder cannot
read with confidence is an error. `ReadOptions::lenient()` skips such records
and lists them in `rejected`.

`value` is the line's numeric value field. That it is the line's amount is
not established. `source_table` is the table that owns the record's page. On the
files checked it is the audit trail: these records are history, not a ledger. See [docs.rs/openqbw](https://docs.rs/openqbw) for the full API.
