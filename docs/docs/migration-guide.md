# Migration guide: leaving QuickBooks Desktop

This guide shows how to use OpenQBW to extract your books from a
`.qbw` file in a format you can take to another accounting product
or hand to your accountant.

**OpenQBW cannot yet extract your books.** It returns the table catalog and
audit-trail records (`abmc_audit_*` tables), which include earlier versions of
transactions. They are not a ledger: totals will not match QuickBooks, and
importing them into another product would create wrong books. Until the current
transaction tables are decoded, migrate from QuickBooks' own exports and keep
the `.qbw` file. The steps below show what OpenQBW can read.

## Step 1: Make a backup

Copy the `.qbw` file to a working directory. OpenQBW is read-only,
but it's good practice:

```console
$ cp mybooks.qbw mybooks.qbw.bak
```

## Step 2: Inventory what is in the file

```console
$ openqbw --lenient catalog mybooks.qbw
```

This prints every user table. Look for the ones you care about:

- `abmc_*_header` -- transaction headers (invoices, bills, payments)
- `abmc_*_*line*` -- line items
- Customer, vendor, item, and account lists also live in `abmc_*`
  tables.

## Step 3: Pick an output format

OpenQBW ships these export targets (`openqbw export` and
`openqbw migrate`; see `openqbw --help`):

| Format | Use when                                            |
|--------|------------------------------------------------------|
| SQLite | You want to query the data, or import to BI tools    |
| CSV    | You want a lowest-common-denominator handoff         |
| IIF    | Only if your target reads IIF and you accept placeholder accounts (below) |

## Step 4: Export

```console
# Strict is the default and stops at the first record it cannot decode.
# Real files often need --lenient, which skips and lists those records.

# SQLite (one file with four tables: transactions,
# transaction_line_items, scan_rejections, meta)
$ openqbw --lenient export mybooks.qbw books.sqlite

# CSV (a directory of files)
$ openqbw --lenient migrate mybooks.qbw --format csv --out csv-out/

# IIF (Intuit Interchange Format). Account names are not decoded, so the
# file uses placeholder accounts
$ openqbw --lenient migrate mybooks.qbw --format iif --placeholder-accounts --out books.iif
```

The IIF file has only placeholder accounts: every transaction posts to
`Accounts Receivable` and every split line to a source-table name, and the
values are not established as line amounts. It holds audit history, so do not
import it into books.

The output is built in a temporary file and replaces the destination only on
success. The commands refuse to write over the input file or a QuickBooks
file.

## Step 5: Read the export for what it is

Do not expect the totals to match a saved P&L, sales report or trial balance:
the records are history, not current transactions. OpenQBW keeps values as
exact decimals, and the value is the line's numeric value field; that it is the
line amount is not established.

## Mapping notes

- **Dates** are stored as SA-day numbers in the on-disk format. Exports
  write the raw number as `txn_date_raw` with a `date_source` column
  recording how it was found (a record with no date, or two candidate
  dates, has none). They are not converted to calendar dates, because the
  conversion offset is fitted to one sample and not checked against a date
  known from another source. IIF needs a `DATE` column, so IIF files carry a
  converted date (the first dated line of each transaction) using that
  unverified offset, or an empty date when no line has one.
- **Values** are exact decimals (`+/- coef * 100^e`). Exports write
  them as decimal text, with the raw bytes in hex beside them.
- **Deleted records** are not recoverable in general. OpenQBW
  parses pages that the page-store currently considers live.

## Limitations

- Password-protected files: structural metadata only; row content
  remains obfuscated until QuickBooks decrypts it on open.
- Multi-user (.QBX, .QBA) files: not yet supported.
- Custom user-defined fields are not exported.

If you hit a limitation, please open an issue with the file
size, QB version, and the failing command. **Do not attach the
file -- attach the redacted output only.**
