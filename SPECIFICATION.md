# QBW File Format Specification (Draft)

**Status:** incomplete, in-progress reverse engineering. Numeric claims
were measured on a private corpus of 112 `.QBW` files (~1.87 GiB), which
is not redistributed (see the README's legal section), and on the
public Rock Castle sample where a section says so.

## 0. Conventions

- Multi-byte integers are denoted `u16_LE` / `u32_LE` etc. (little-
  endian unless stated). Endianness is observed, not assumed.
- Offsets are in **bytes from start-of-file** unless noted.
- "QBW" here = QuickBooks Desktop **company** file (`.QBW`). Sibling
  formats (`.QBB`, `.QBM`, `.TLG`, `.ND`, `.DSN`, `.QBA`) have their
  own shape. Section 1.1 describes one observed QBW backup wrapper.

## 1. File family overview

| Extension | Role (hypothesised)                              | Corpus? |
| --------- | ------------------------------------------------ | ------- |
| `.QBW`    | Primary company database.                        | 112 files |
| `.QBB`    | Compressed backup of a `.QBW`.                   | 2 files |
| `.QBM`    | "Portable" company file (compact backup).        | 0 |
| `.TLG`    | Transaction log / WAL companion to a `.QBW`.     | 0 |
| `.ND`     | Network descriptor (small text config).          | 0 |
| `.QBA`    | Accountant's copy.                               | 0 |

### 1.1. Zlib QBW backup wrapper

Two private, locally readable QuickBooks Desktop backups from 2026 are
Compound File Binary containers (signature `d0 cf 11 e0 a1 b1 1a e1` at
file offset 0). The root `Compression_Header` stream begins at logical
stream offset 0 with `Compression_Format=Deflate_ZLIB;`, followed by a
version field. The root `file_COMPANY_FILE` stream starts at logical stream
offset 0 with a zlib header (`78 da` in both samples). Inflating it consumed
the entire stream in both samples and produced page-aligned payloads with the
QBW magic at offset `0x14` of the inflated data. The existing QBW reader
loaded both payloads in lenient mode and reported catalog warnings.
The reader checks only the `Compression_Format=Deflate_ZLIB;` prefix of the
header; the version field after it is not interpreted. Other compression
methods and the structure of auxiliary streams are not described.

## 2. High-level layout of `.QBW`

A `.QBW` file is a **paged, fixed-size-page, encrypted database**
container, empirically consistent with a SAP/Sybase **SQL Anywhere**
database image (ASA / iAnywhere) with bulk page contents encrypted.

Whole-file facts (corpus-wide, 112/112 files):

| Fact                                  | Value |
| ------------------------------------- | ----- |
| Minimum file size                     | 12,955,648 B |
| Maximum file size                     | 44,126,208 B |
| Greatest common divisor of all sizes  | **4096 B** |
| % of files where `size % 4096 == 0`   | 100% |
| % of files where `size % 8192 == 0`   | 51% |

→ **Page size is 4096 bytes (4 KiB)** and a file is exactly
`page_count × 4096` bytes long. See [C.2](#c2-page-size).

### 2.1 Page-0 is the *superblock*

Page 0 is the only page that contains extensive plaintext structure.
Pages 1..N are high-entropy (encrypted payload) but **every** page
(including encrypted ones) ends with a 4-byte integrity footer - see
§2.2.

### 2.2 Universal per-page CRC-32 footer

For **every** page of **every** file in the corpus (456,521 pages
across 112 files) the final four bytes of the page are the
zlib/IEEE CRC-32 of the first 4092 bytes of the same page, stored
little-endian:

```
page[0x0FFC..0x1000] == u32_LE( zlib.crc32( page[0x0000..0x0FFC] ) )
```

100 % match, 0 failures. This holds for encrypted pages as well, which
means the CRC is computed over the on-disk (ciphertext) bytes: the
encryption layer runs *before* CRC stamping, so a parser can validate
page integrity **without** knowing the encryption key.

### 2.2a Universal 12-byte page trailer (C.12)

The 12 bytes immediately before the CRC-32 footer - offsets
`0xFF0..0xFFB` - have a fixed layout, proven by scanning all
456 409 non-zero pages across 112 files with **zero invariant
failures**:

| Offset | Size | Field         | Notes |
|-------:|-----:|---------------|-------|
| 0xFF0  | 1    | `flag_ff0`    | per-type variable byte |
| 0xFF1  | 1    | `flag_ff1`    | almost always `0x00` (rare `0x01`) |
| 0xFF2  | 1    | **`page_type`** | ASCII letter; see table below |
| 0xFF3  | 1    | `zero_ff3`    | **always `0x00`** (checked) |
| 0xFF4  | 1    | `meta_ff4`    | varies per page type |
| 0xFF5  | 1    | `meta_ff5`    | varies per page type |
| 0xFF6  | 6    | `zero_ff6`    | **always `00 00 00 00 00 00`** (checked) |
| 0xFFC  | 4    | `crc32_le`    | zlib CRC-32 over `page[0x000..0xFFC]` |

Corpus-wide frequency of the page-type byte at 0xFF2
(456 409 pages, 112 files):

| Byte | ASCII | Count  | %      | Working name / guess |
|-----:|------:|-------:|-------:|----------------------|
| 0x45 | `'E'` | 242 460 | 53.12 % | **E**xtent / data page |
| 0x41 | `'A'` | 208 783 | 45.74 % | **A**llocation / free-space map |
| 0x4D | `'M'` |   3 159 |  0.69 % | **M**ap / metadata |
| 0x48 | `'H'` |     550 |  0.12 % | **H**eader block |
| 0x43 | `'C'` |     492 |  0.11 % | **C**atalog |
| 0x40 | `'@'` |     448 |  0.10 % | reserved / bootstrap (pages 4..7) |
| 0x49 | `'I'` |     421 |  0.09 % | **I**ndex (page 1 is typically this) |
| 0x47 | `'G'` |      96 |  0.02 % | unknown |

The page trailer is the **only** fully-structural region observed on
pages 1..N so far. Combined with the page CRC it gives a parser the complete
page integrity+typing protocol without touching page contents.

### 2.2b Pages decompose into 8 × 512-byte sectors; many sectors are pure fill (C.13)

Each 4 KiB page is physically 8 sectors of 512 bytes. For every
sector, either every adjacent byte-difference is a single constant
`step` (mod 256) - in which case the sector is a **pure arithmetic-
progression fill** carrying no information - or the sector carries
real data. The choice is deterministic by page type:

| page type | sectors 1..6 pure-fill % | real data lives in |
|-----------|:------------------------:|--------------------|
| `'C'` catalog | **100.0 %**         | sector 0 and sector 7 only |
| `'H'` header  | **100.0 %**         | sector 0 and sector 7 only |
| `'M'` map     | **94..100 %**       | sector 0 and sector 7 only |
| `'I'` index   | sectors 0..4,6: 0 %, sector 5: 85.7 % | sectors 0..4, 6, 7 |
| `'A'` alloc   | 46..60 %            | sparsely - bitmap overlays |
| `'E'` extent  | 5..6 %              | nearly all 4080 body bytes |
| `'@'` boot    | ~25..75 % (mixed)   | bootstrap pages 4..7 |

(Measured on 10 772 data pages of Rock Castle Construction.)

Consequences for a parser:

1.  For `'C'`, `'H'`, `'M'` pages, only the first 512 B and the
    last 512 B of the page (≈1008 B of payload, net of the trailer)
    need to be parsed. The middle 3 KiB is fill.
2.  The fill is a deterministic function of `(page_number,
    sector_index)` - it is independent of the individual file - 
    which is what makes ~14 % of pages byte-identical between
    unrelated files (§4.1) and rules out any per-file keying.
3.  The first byte of consecutive pure-fill sectors within a page
    increments by 1 (e.g. sectors 1..6 of page 4 start with
    `0x31, 0x32, 0x33, 0x34, 0x35, 0x36`). The exact formula for
    the AP `step` vs `(page, sector)` is not yet linear and is
    open; a likely candidate is a rolling phase index into the
    38-byte SAP copyright string (§3.4).


### 2.2c The AP fill is an additive keystream (C.14)

Pages 1..N are **obfuscated, not encrypted**, by a deterministic
per-sector arithmetic progression added mod 256 to the SAP SQL
Anywhere plaintext:

```
stored[i] = ( base(page, sector) + i * step(page, sector) + plaintext[i] ) mod 256
```

- `base` and `step` are 8-bit constants depending on
  `(page_number, sector_index)` only. They do **not** depend on
  file identity, which is why ~14 % of pages are byte-identical
  between unrelated files (C.8) and why the corpus clusters into
  6 shipped templates (C.10).
- Empty regions of an SA page carry `plaintext = 0`, so the stored
  bytes reduce to the pure AP fill (C.13).
- `step` is recovered as the modal adjacent byte difference of the
  sector; `base` is then chosen to maximise AP match count. A
  closed-form expression for `(base, step)` as a function of
  `(page, sector)` is still open.

Applying `plaintext[i] = (stored[i] − fill[i]) mod 256` to page 11
of the Rock Castle sample recovers actual SA system procedure
identifiers:

```
...0a sp_columns 01 50 03 ...
...0b sp_password...
...0d sp_addmessage 01 50 03 ...
...0b sp_addlogin 01 50 03 ...
```

and a row-slot directory counting down from `0x0fca` to `0x01c2` - 
the canonical SA **page → slot → record** layout. That is direct
evidence the payload is a genuine SAP SQL Anywhere 17.0.4 database.


### 2.3 Underlying engine: SAP SQL Anywhere 17.0.4 build 2182

Page 0 contains, starting at offset `0x401` and repeated (rolled) to
fill offsets `0x400..0x1000`, the fixed 38-byte SAP SQL Anywhere
sector-fingerprint string

```
"2182 SAP SE, Copyright (c)2015 17.0.4."
```

...which pins the embedded engine to **SAP SQL Anywhere 17.0.4 build
2182** (2015 release). The substring `"17.0.4.2182 SAP SE, Copyright
(c)2015"` is present in page 0 of 112/112 files.

## 3. Page-0 superblock

The first 64 bytes of every `.QBW` are a fixed-layout header. Byte
roles were determined by the conservation map below (`.` = byte is
identical across all 112 files, `f` = 2-4 distinct values (flag),
`V` = high-cardinality variable):

```
 off   0  1  2  3  4  5  6  7  8  9  a  b  c  d  e  f
0x00   .  .  .  .  .  .  f  .  V  V  .  .  .  .  .  .
0x10   .  .  .  .  .  .  .  .  .  .  .  .  V  V  .  .
0x20   V  V  .  .  V  V  V  V  V  f  V  V  V  .  .  .
0x30   .  .  .  .  .  .  .  .  .  .  .  .  .  .  .  .
```

### 3.1 Superblock header (offsets 0x00 - 0x2F)

| Offset | Size | Type     | Name                  | Notes |
| -----: | ---: | -------- | --------------------- | ----- |
| 0x00   | 6    | zeros    | `reserved_0`          | Always `00 00 00 00 00 00`. |
| 0x06   | 1    | u8 flag  | `flags_06`            | Observed values: `0x09` (105/112) and `0x49` (7/112). The 7 `0x49` files are all "Getting Started / Chapter 1 / Chapter 13 / Managing Company Files" demo files. Semantic unknown. |
| 0x07   | 1    | zeros    | `reserved_07`         | Always `0x00`. |
| 0x08   | 4    | u32_LE   | `file_id_lo`          | Unique per file (111/112 distinct). Candidate: low half of a 64-bit file UUID / random salt. |
| 0x0C   | 4    | zeros    | `reserved_0C`         | Always `00 00 00 00`. |
| 0x10   | 4    | u32_LE   | `format_major`        | Always **3**. Candidate: major format version. |
| 0x14   | 4    | u32_LE   | **`magic`**           | Always **`0xDA7ABA5E`** (bytes `5E BA 7A DA`). |
| 0x18   | 2    | u16_LE   | `version_a`           | Always **201** (`0x00C9`). |
| 0x1A   | 2    | u16_LE   | `version_b`           | Always **12** (`0x000C`). |
| 0x1C   | 2    | u16_LE   | `page_count_hint`     | Non-constant; `= total_pages − 128` almost always. See §3.2. |
| 0x1E   | 2    | zeros    | `reserved_1E`         | Always `00 00`. |
| 0x20   | 4    | u32_LE   | `unknown_20`          | Varies per file. |
| 0x24   | 4    | u32_LE   | `unknown_24`          | Varies per file. |
| 0x28   | 1    | u8       | `unknown_28`          | Varies per file. |
| 0x29   | 1    | u8 flag  | `flags_29`            | `0x00` (72/112) or `0x01` (40/112). |
| 0x2A   | 4    | u32_LE   | `created_stamp`       | Database creation time: minutes since 1600-02-29 (section 3.1a). |
| 0x2E   | 2    | const    | `const_2E`            | Always `04 00`. |
| 0x30   | 16   | zeros    | `reserved_30`         | Always 16 zero bytes. |

### 3.1a Timestamps (minutes since 1600-02-29)

The `u32_LE` at `0x2A..0x2D` is a count of minutes since 1600-02-29,
the epoch of DATE and TIMESTAMP column values (reported in issue #22).
It is the database creation time. On all
112 corpus files it decodes to a time between 2017-08-10 and
2020-08-18, in six distinct values that match the template files the
corpus was built from (55 files 2017-08-10 23:31, 24 files 2017-10-06
09:29, 20 files 2017-12-20 10:03, 2 files 2018-07-14 13:15, 3 files
2020-05-07 11:47, 8 files 2020-08-18 07:05). Its high byte is `0D` on
every file; the bytes at `0x2E..0x2F` are the constant `04 00`.

The SYSTABLE row stamp (section 5) uses the same unit. Minutes convert to Unix
seconds as `minutes * 60 - 11670998400`. A value that decodes outside
1990-01-01..2100-01-01 is not treated as a time. The row stamps of a
file differ from its creation stamp: on the Rock Castle sample (created
2020-08-18 07:05) 178 of 683 rows carry 2020-08-18 14:04 and 467 carry
2020-10-13 14:31, later than creation.

This reading was reported by SmithJesko in issue #45, who found it on
QuickBooks 2012 files (SQL Anywhere 11), where the SYSTABLE stamp varies
per row and the superblock value is within one minute of the most common
row value.

### 3.2 Page-count hint

The `u32_LE` at offset `0x1C` is `total_pages − 128` for the vast
majority of files (`total_pages = file_size / 4096`). Across 112 files
the difference `total_pages − hint` is ≥ 78, usually exactly 128. This
strongly suggests the first 128 pages (524 288 B) are *reserved /
metadata* and the hint counts the data pages after them.

_Validate_ this once we have an explicit page-usage bitmap.

### 3.2a  Middle zero band (0x040 - 0x162)

Largely zero with a few file-specific bytes around offsets `0x06C`,
`0x096`, `0x0A0`, `0x0B8`, `0x0C8`. Not yet decoded.

### 3.2b  Secondary header block (0x2BC - 0x2E4)

A second dense structure block, ~40 bytes long, containing two
repeated 8-byte values (e.g. `31 9C 41 3F 90 92 B4 00` appears twice
per file) and what looks like a UUID
(`58 E1 D7 49 46 AD 44 6B A0 5A 9C 8B C4 5C EB C5` - version nibble
`0x4` → UUIDv4). Function unknown. Candidates: LSN pair + instance
UUID.

### 3.3 Plaintext collation / codepage block (≈ offsets 0x162 - 0x1FF)

Near the middle of the 4 KiB superblock there is a plaintext region
that contains the SAP SQL Anywhere collation names:

```
0x0162  57 02 00 00 31 32 35 32 4c 41 54 49 4e 31 00 ...    |W...1252LATIN1..|
0x01B8  77 69 6e 64 6f 77 73 2d 31 32 35 32 00 ...           |windows-1252..|
0x01D4  55 43 41 00 ...                                      |UCA..|
0x01FC  55 54 46 2d ...                                      |UTF-|  (probably UTF-8)
```

- `1252LATIN1` - default / CHAR collation.
- `windows-1252` - CHAR codepage label.
- `UCA` - Unicode Collation Algorithm (alternate / NCHAR collation).
- `UTF-8` (truncated in our window) - NCHAR codepage label.

These four strings, in this order, are the SAP SQL Anywhere "language
/ collation" record written verbatim into the ASA database header.
Their presence in every `.QBW` at the same position is the strongest
single piece of evidence that `.QBW` payload is an obfuscated SQL
Anywhere database image.

### 3.4 Page-0 copyright-fingerprint region (0x400 - 0xFFC)

Offsets `0x400..0xFFC` (3 068 bytes) are a single deterministic
pattern: the 38-byte string `"2182 SAP SE, Copyright (c)2015 17.0.4."`
repeated as a rolling cycle. The byte at the very start of each
0x200-aligned sector (`0x400`, `0x600`, `0x800`, `0xA00`, `0xC00`,
`0xE00`) is a phase index that selects which rotation of the 38-byte
string the sector starts at. Last four bytes (0x0FFC..0x1000) are the
CRC-32 footer (§2.2).

## 4. Page 1 ... N - "encrypted" payload

Every page after page 0 observed so far is high-entropy (Shannon
entropy near 8 bit/byte) in isolation.

### 4.1 The obfuscation is *not* per-file keyed

Comparing pages of two unrelated `.QBW` files from the same
QuickBooks distribution:

| Metric                                              | Observed | Random-noise expectation |
| --------------------------------------------------- | -------- | ------------------------ |
| Pages byte-identical between the two files          | 14.2 %   | ~0 %                     |
| Mean zero-bytes per 4096-byte XOR(page\_A,page\_B)  | 2460.4   | 16.0                     |
| Mean Shannon entropy of XOR(page, page) (first 64)  | 0.247 b  | 8.000 b                  |

→ Whatever transformation produces the on-disk ciphertext is
**deterministic in `(page_number, byte_offset)` alone**. The per-file
`file_id_lo` at 0x08 is *not* an encryption key; two files with
different `file_id_lo` values still produce the same ciphertext for
the same (page, offset) wherever their plaintexts coincide.

### 4.2 Arithmetic-progression residue in "empty" pages

Several data pages exhibit byte sequences of the form
`byte[i] ≡ (S · i + C) (mod 256)` for a page-specific step `S` and
constant `C`. Example (file #0, page 6, offsets 0x00..0x1F):

```
  63 66 69 6c 6f 72 75 78 7b 7e 81 84 87 8a 8d 90
  93 96 99 9c 9f a2 a5 a8 ab ae b1 b4 b7 ba bd c0
```

Exactly matches `(3 · offset + 0x63) mod 256` with zero residual.
Across the first 100 pages of that file the best-fit `(S, C)` pair
covers up to **~13 %** of each page's bytes in tight runs. Candidate
explanations (untested):

- SAP SQL Anywhere's "free sector" / "unused slot" fill pattern - 
  an on-disk marker pattern analogous to the page-0 copyright
  fingerprint, but numeric.
- B-tree slot-offset arrays naturally forming arithmetic sequences
  when slots are packed at a regular stride.

Together with §4.1 this strongly suggests the payload is **not**
encrypted at all: pages 1..N are genuine SA 17.0.4 on-disk pages,
and the "randomness" is simply SA's binary structure (per-page CRC,
LSN, hashed b-tree index entries, numeric fill patterns). Formal
refutation/confirmation is the next milestone.

### 4.3 Next experiments

- Attempt to parse page 1 assuming a documented SA page-header
  layout (type, size, LSN, prev/next pointers).
- Decode the SA `SYSTABLE` catalog root pointer, which in SA is at a
  known well-known offset in the superblock (candidate offsets 0x20,
  0x24 of our page 0 - both vary per file).
- Locate `SYSCOLUMN` / `SYSUSER` / `SYSDOMAIN` to validate that we
  are reading real SA structures.

## 5. Record / row encoding

Partially understood. SYSTABLE rows carry an 8-byte invariant record
tag immediately before the `table_name` column:

```
05 00 00 00                    row marker (constant on all SYSTABLE rows)
<table_id u32_LE> 00 00 00 00  32-bit id, zero-padded to 8 bytes
<stamp u32_LE> 00 00 00 00     row stamp (minutes since 1600-02-29)
<name_len u8> <name ASCII>
...                              trailer (see below)
```

The row stamp is a `u32_LE` count of minutes since 1600-02-29 (same
unit as section 3.1a), reported in issue #45. In the examples, `b1 0d 19 0d` is
2017-12-20 04:33 and `59 2a 16 0d` is 2017-08-10 18:01. It varies by
file, and on QuickBooks 2012 files by row. The reader accepts any 4
bytes there and reports a value outside 1990..2100 as absent.

The trailer immediately after the name contains monotone sequences
of table-local fields. On consecutive rows of the SA system schema
the `u32_LE` at offset +21 past the name increments by one per
table, matching the SA `object_id` space; the `u16_LE` at offset +6
(`4e 3c`, `4e 3e`, `4e 40`, `4e 42` ...) also moves monotonically.
The trailer's `col_count` (+6), `data_root_page` (+34, first/leftmost
leaf of the table's B-tree), and `last_page` (+50, rightmost leaf) are
now identified and extracted (`crates/openqbw/src/systable.rs`); actual
B-tree traversal from `data_root_page` is not implemented, so these
still only drive the position-heuristic attribution in
`page_attribution.rs`, not a real leaf walk. The rest of the trailer's
variable-field layout past `last_page` is still open.

Rows smaller than the SYSTABLE header padding, non-SYSTABLE tables,
and rows in other system tables (SYSCOLUMN, SYSINDEX, ...) have not
been decoded yet - their record tags may differ.

Our reader anchors purely on the 21-byte tag (`05 00 00 00 <tid> 00
00 00 00 <magic 4B> 00 00 00 00 <name_len>`) and scans forward from
there; it never assumes the tag is the start of the underlying SA
slotted-page row. That matters because it isn't: on a QuickBooks
Enterprise 24.0 file, the row is length-prefixed and begins 34 bytes
*before* the tag (openqbw#16, reported by @pete-green). A reader that
assumed the tag was the row start would land mid-row. This doesn't
affect the current tag-anchored scan, but matters for any future work
that needs the row's true boundaries (e.g. computing row length from
the slot array, per §6's open prelude-field questions).

### 5.1 The row prefix carries the SYSCOLUMN owner id

One field of that prefix *is* now identified. A `u32_LE` sitting **30
bytes before the row tag** holds the same id that `SYSCOLUMN` rows
carry in their `owner_object_id` field, which makes it the bridge from
a table's columns to the table's name:

```
... <table_id u32_LE> ..26 bytes.. 05 00 00 00 <tid u32_LE> 00 00 00 00
    ^ row_offset - 30                          ^ row_offset
    <magic 4B> 00 00 00 00 <name_len u8> <name>
```

This `table_id` is a different namespace from the row's own `<tid>`:
`<tid>` advances by roughly one per *column* in the file and tracks the
SA `object_id` space (§5 above), while the prefix id is the compact
per-table counter that `SYSCOLUMN` rows point at. On
`B22_Sample.qbw`, `abmc_invoice_header` has `<tid>` 5884 and prefix id
3073, and owner 3073's `SYSCOLUMN` rows are its columns
(`target_id`, `transaction_date`, `customer_id`, `ship_date`,
`po_num`, `ipn_payment_info`, ...).

Evidence, over the six TLR 2021/2022 practice files tested
(`crates/openqbw/src/owner_bridge.rs`):

- the distance is the same 30 bytes on every file, and calibration
  (trying 4..=96 and keeping the distance that explains the most
  distinct `(name, owner)` pairs) picks it by a factor of ten over
  the runner-up;
- it resolves 401-420 of the ~650 table names per file, against
  115-144 for the `SYSOBJECT` name scan;
- the map is near-injective (e.g. 421 distinct owners for 420 names on
  `B22_Sample.qbw`) and near-monotone against the row's `<tid>`
  (11-17 inversions per file);
- where it overlaps the independent `SYSOBJECT` scan the two agree on
  92-96% of shared names, and in the disagreements checked by hand the
  prefix id is the one whose columns match the table (the scan had
  `v_TransactionLink` pointing at `SYSPROCPARM`-shaped columns, the
  prefix id points at `TxnID_1`/`TxnID_2`/`LinkType`).

The remaining prefix bytes, and the fields between the prefix id and
the tag, are still unassigned. See openqbw#19.

### 5.2 The line-item value field

A line-item record is anchored by the 25 bytes `00 00 00 00 10 <16 base62
chars> 00 00 80 3F`: the parent transaction's QB-ID and a `float32(1.0)`
quantity. The field right after the anchor is a SQL Anywhere NUMERIC value,
laid out as described in openqbw#22 (pete-green, section 2.1):

```
[k] [ctrl] [d0] [d1] ... [d(k-1)]       width 2 + k
```

- `k` is the digit count, 1 to 10.
- The digits are base 100, least significant first, each 0 to 99:
  `coef = sum(d[i] * 100^i)`.
- `ctrl & 0x80` is the sign (set is negative). `(ctrl & 0x7F) - 64` is the
  base-100 exponent `e`.
- The value is `+/- coef * 100^e`, an exact decimal.

Examples: `02 40 08 02` is 208, `01 41 03` is 300, `02 3F 2F 4B` is 75.47,
`02 BF 2D 22` is -34.45, `03 3F 39 56 2F` is 4786.57, `02 C0 3C 09` is -960
and `03 BF 32 31 03` is -349.50. The common control bytes are `3F`, `40`,
`41` and `BF`, `C0`, `C1` (`e` = -1, 0, 1).

The reader decodes a field when `1 <= k <= 10`, every digit is at most 99,
the field lies inside the page and `e` is in -1..=2. Any other field keeps
its raw bytes and is counted by reason: `k = 0` (`00 81` is the usual
shape, reason `zero_length`), a digit above 99 (`digit_over_99`), an
exponent outside -1..=2 (`exponent_out_of_range`), or a field whose length
byte is the first or last byte of a 512-byte sector, or whose bytes cross a
sector boundary (`sector_boundary`). Each sector of a page has its own
keystream step (section 2.2b), so a field spanning two cannot be shown to be
read correctly; it is undecoded whatever its digits look like. When the
length byte is unreadable the raw bytes are only `[k][ctrl]`, the field
width is unknown and no date is searched for after it. A length byte above 10
anywhere else, or a field cut off by the page end, is a record error.

Evidence for this layout is in the file itself. `openqbw --lenient verify`
on the Rock Castle sample reports 1238 of 2107 parent groups of three or more
lines, all of whose values decode, summing to exactly zero under this reading
(58.8%). Shuffling the decoded values among the lines of those 2107 groups
(group sizes kept, 20 shuffles) left 0 to 2 groups summing to zero. Every
group that balanced under the earlier readings (unsigned u24; sign-bit u23)
still balances. Those two readings are contradicted by the data and are not
used.

The exponent range is the one the balanced groups use: on the Rock Castle
sample every line of a group that sums to zero has `e` in -1..=2. Outside it
the sample has two decoded-looking fields, `01 C5 17` (-23 x 100^5) and one
with `e` = -3, neither plausible as a stored value, so wider exponents are
not read.

Known limit: an anchor that itself straddles a 512-byte sector boundary may
not be found, so its line item is not read. On the Rock Castle sample, anchors
that start in the last 24 bytes before a sector boundary (in-sector offsets
488..511) are mostly not found: offsets 488..491 never, offsets 492..507 0 to
3 times each (16 in all), and offsets 508..511 11, 10, 20 and 30 times,
against about 111 for each of the other offsets. That puts the loss near 4.5%
of line items. The reader counts the anchors that start at in-sector offsets
488..507 but does not read them: it looks for the 5-byte prefix
`00 00 00 00 10` followed by the base62 ID characters that lie before the
boundary (all 16 from offset 488 to 491, fewer after, and none of the
quantity bytes), where the whole 25-byte anchor does not match. On the sample
that finds 123 to 170 candidates at each of those 20 offsets and about 2,880
in all, reported in the `sector_boundary_anchors` warning as "about" because
it cannot tell a cut line item from other data that starts the same way (the
few ID characters checked near offset 507 match easily). Anchors that start
at offsets 508..511 are not counted: the boundary cuts the prefix itself, and
one to four zero bytes at the end of a sector are not distinguishable from
padding. Reading across the boundary is not implemented.

What is not established:

- That the field is the line's amount. No header total, and no
  quantity-times-rate relation, has been found to link it to an amount.
- What a `k = 0` field means. Reading it as zero lowers the balance rate, so
  it stays undecoded.
- Why these records are in the audit trail and how it relates to the current
  rows (section 5.4).

### 5.3 Long-value pages

After the per-sector additive layer is removed, a data page's 512-byte sectors
are still stored circularly rotated. On sector 0 the rotation can be read from
the page itself: the page number (u32 LE) is the first field of the page
header, so the logical sector starts where those four bytes are and wraps
round. In that un-rotated sector, header byte 16 is `0x04`, byte 17 is the
page kind and the u32 at offset 24 is the owner table id. This header frame
and the rotation were first described in opensqlanywhere#16 (pete-green) and
reproduced there on SQL Anywhere 11 files (SmithJesko). The basis for using
them here is this project's own check on public SQL Anywhere 17 files, below.

Kind `0x14` pages hold long values. On two public Enterprise-era files
(`flags_06` `0x29`), with this reader's decoding, 219 of 580 and 353 of 1568
high-entropy data pages have the page number, `04 14` at offset 16 in
un-rotated sector 0. A zlib stream there passes the check on 56 and 49 of them:
it ends with a valid checksum, or decodes without error for at least 256 bytes
up to the end of the sector. Only these are counted as `compressed_pages`
instead of opaque.

Not established: the rotation of the other sectors from the page alone, and
therefore the contents of a long value that leaves sector 0. Continuation
pages of a long stream have no zlib header and stay opaque.

### 5.4 The page owner, and where the records are

A row page names its table in its header. Sector 0 is stored rotated (section
5.3), so the header is found at the stored page number (`u32_LE`) and offsets
count from there, wrapping at the end of the sector: byte 16 is `0x04` on a
row page and the `u32_LE` at 24 is the owner table id. The owner field was
taken from SmithJesko's qbw2012-re (`scripts/page11.py`, Apache-2.0, commit
9ee795b), which reads SQL Anywhere 11 files. The check here is on SA17: 112
QuickBooks practice files and two public Enterprise-era files (`flags_06`
`0x29`). On Rock Castle 8,025 of 8,172 data pages give an owner this way.

The owner id is the table id of section 5.1, 30 bytes before a `SYSTABLE` row
tag. Of the distances 16, 29, 30 and 44, 30 names the most owned pages on
every one of the 114 files.

The audit trail of transaction lines, `abmc_audit_lineitem`, owns nearly every
page the line-item and header scans read records from, but its `SYSTABLE` row
is recovered on only 10 of the 101 files that have such pages. Two other
catalog rows spell out its name with the same id before it:

| row text | id, bytes before the name | files where it gives the owner id |
|---|---|---|
| `abmc_audit_lineitem_audit_header_abm_id` (an index) | 29 | 98 of 101 |
| `abmc_audit_lineitem UNIQUE (` (a constraint definition) | 25 | 30 of 101 |

Together they name it on all 101. The id is 3029 on the practice files and
3035 on the Enterprise-era files. An id that these rows and `SYSTABLE` give to
more than one name is not used.

Of the 229,543 records read from the 114 files, 229,508 are on
`abmc_audit_lineitem` pages, 30 are on pages with no known owner and 5 are on
`abmc_invoice_lineitem` pages. So `line_items()` and `transactions()` return
audit history. The table's constraint row starts
`abmc_audit_lineitem UNIQUE (transaction_id,revis`, which is why it is read as
keeping more than one revision of a transaction's lines. How the
audit rows relate to the current `abmc_*_header` and `abmc_*_lineitem` rows is
not established, and the reader does not decode those.

Not established: a general way to name a table whose `SYSTABLE` row is not
recovered. Under half of the owned pages on these files can be named.

## 6. Slotted catalog pages

Deobfuscated catalog pages follow the classic SAP SQL Anywhere
**slot-directory** layout: variable-size rows live in the page body
and a descending array of little-endian row offsets points at them.

Observed structure on the Rock Castle sample:

- **Page 2** (type `A`, index catalog): slot scan starts at `0x069`,
  the actual array starts at `0x06B` after a zero sentinel, there are
  **39 slots**, and the smallest row offset is `0x0076`. Prelude bytes
  immediately before the array decode as
  `[0x0404, 0x30C6, 0x0076, 0x0027, 0x0001, 0x0000]`.
- **Page 11** (type `E`, SA procedure catalog): slot scan starts at
  `0x06F`, array starts at `0x071`, there are **124 slots**, and the
  smallest row offset is `0x01C2`. Prelude bytes contain
  `[0x0404, 0x7265, 0x01C2, 0x007C, 0x05B4, 0x0000]`; the leading
  `0x7265` is likely row tail, not header.
- **Page 340** (type `E`, system-table list): slot scan starts at
  `0x09B`, array starts at `0x09D`, there are **44 slots** of which
  **2 are deleted** (`0x0000` interior entries), and the smallest live
  row offset is `0x01F8`. Prelude bytes decode as
  `[0x0304, 0x022C, 0x01F8, 0x002C, 0x0001, 0x0000]`.

In all three pages:

- the slot array is monotonic decreasing;
- the slot-count field in the prelude matches the number of slot
  entries, not just live rows;
- the array may start on an **odd byte boundary**;
- a zero sentinel word may appear immediately before the first slot.

The precise semantics of the non-count prelude fields are not yet
assigned.

## 7. Encryption & obfuscation

There is **no keyed encryption layer**. Three independent lines of
evidence (C.8, C.10, C.11) rule it out. But there *is* a lightweight
obfuscation layer: an 8-bit per-sector arithmetic progression added
mod 256 to the SA plaintext (C.14, §2.2c). Removing it is a
purely-deterministic per-(page, sector) operation, not a key, and
recovers genuine SAP SQL Anywhere 17.0.4 page contents.

Evidence:

1. **Pairwise file comparison.** 14 % of pages are byte-identical
   between two unrelated files; the XOR has entropy 0.25 bit/byte.
   (C.8.)
2. **Template clustering.** The 112-file corpus partitions into 6
   byte-identical schema templates. Pages 0..200 are shipped
   identically with every new company file in the cluster. (C.10.)
3. **Block analysis.** The most common 16-byte block on disk is
   `00...00` (540 occurrences across 20 random files × 50 pages).
   The second-most-common blocks are literal ASCII fragments of
   the SAP copyright string. Any deterministic keyed encryption
   (AES-ECB, XOR-with-fixed-keystream, ...) would destroy this
   signature. (C.11.)
4. **Plaintext recovery.** Subtracting the per-sector AP fill from
   page 11 of Rock Castle reveals ASCII strings `sp_columns`,
   `sp_password`, `sp_addmessage`, `sp_addlogin` and a monotonic-
   decreasing u16 slot directory - real SA catalog data. (C.14.)

The on-disk bytes of the payload are the logical SAP SQL Anywhere 17
pages, obfuscated by an additive per-sector arithmetic progression
whose `(base, step)` is a function of `(page_number, sector_index)`
alone. No secret key is required at any point.

## 8. Open questions

1. ~~What is `flags_06`? Why 0x09 vs 0x49 and nothing else?~~ Partly
   answered (openqbw#16, @pete-green): it's a bitfield over base `0x09`,
   not an enum - `0x49 = 0x09|0x40` (bit 6), and a QuickBooks Enterprise
   24.0 file adds `0x29 = 0x09|0x20` (bit 5). See
   `opensqlany::Superblock::flags_06_variant_bits`. What any given bit
   *means* is still unknown.
2. ~~Is `version_a = 201` / `version_b = 12` an ASA schema version
   pair?~~ Answered no (openqbw#16, @pete-green): the triple
   (`version_a=201`, `version_b=12`, `format_major=3`) is identical
   across every file tested from QuickBooks 2018 through Enterprise
   2024, including different product editions - an engine-format
   constant, not a version signal.
3. Are pages 1..127 really reserved (§3.2), and what do they hold?
4. Do `.TLG` files share the page-0 superblock, or do they use a
   completely different journal format?
5. What do the non-count prelude fields mean on slotted pages
  (`0x0404`, `0x30C6`, `0x0304`, `0x022C`, `0x0001`, `0x05B4`, ...)?
6. Why do QB UI pages such as pn 1328/1329 not expose a clean slot
  directory under the current per-sector recovery model?

## 8a. Template clustering (C.10)

Hashing page 3 of every file in the corpus produces only **6 distinct
hashes** across 112 files. The clusters line up with the QuickBooks
distribution + flavour:

| files | hash prefix | composition |
|------:|-------------|-------------|
|    55 | `a68289bc...` | 11 files each from five QB distributions (2018, 2020, 2021, 2022, ...) |
|    24 | `8fc7be19...` | 4-5 files each from the same five distributions |
|    20 | `a536c856...` | 4 files each from the same five distributions |
|     8 | `1b4a8402...` | `Mastering QuickBooks for Contractors` only |
|     3 | `ef33a71f...` | `Mastering QuickBooks for Contractors` only |
|     2 | `298853cb...` | `UserBooks2018E-2` only |

Within each cluster, page 3 is **byte-identical**, as are many other
pages in the 0..200 range. This is unmistakably a shipped
schema/template image: every new company file is seeded from one of a
small set of fresh SA databases that already contain the QuickBooks
system catalog (SYSTABLE, indexes, stored procedures, ...) and then the
user's data is written on top.

Consequences for the parser:

- The schema is (mostly) static and discoverable. Once one template's
  catalog is decoded, the result generalises to every file in the
  cluster and largely to the others.
- This reinforces C.8: the bytes shared across files cannot be
  encrypted with a per-file key.

## 8b. Dead ends and methodology notes (independent Enterprise 24.0 decoder)

@pete-green built an independent byte-level reader against a QuickBooks
Enterprise 24.0 file, hit a real blocker, and wrote up what didn't work
before stopping (#17). Recorded here so the negative results aren't
lost and the blocker is characterised for whoever picks it up next.
Clean-room, byte-level, single lawfully-owned file; several claims were
scored against an external reference that isn't redistributable, so
only the byte-derived structural claims are reproduced below (see #17
for the full writeup, including what rests on that reference).

**The open blocker: multi-page LONG VARBIT allocation and chaining.**
A `LONG VARBIT` value longer than one page splits across pages with
head flag `02`, continuation pages flagged `01`, trailer suffix `45
00`, chunk sizes of 4,040 bytes (head) then 4,096 (continuations), and
exactly one sector-7 hole per page transition. What's unresolved: page
lists exist in more than one physical copy with *different* runs (one
16,908-byte value had a copy headed `864638` then `864639-864642`, and
a second copy headed `863915` then `864279-864282`), with no
discovered rule for choosing between them - reassemble either copy and
you can't tell if it's the current one. Sub-questions in the order
they blocked progress: native head/continuation detection without a
supplied page list; ordering and pointer-following across the chain;
**copy/version selection**; sector-7 hole and trailer recovery. A
reader that just accepts contiguous values ≤ 4096 bytes sidesteps this
at the cost of large values being silently absent from its output.

**Methodology notes, more transferable than the blocker itself:**

- A row reader addressing with `(row + delta) % 512` can reproduce its
  own output exactly and still be wrong in two directions on a
  page-linear layout: rows straddling a 512-byte logical boundary
  become structurally invisible, and some accepted rows are stitched
  (head of one row spliced onto the body of another). It survived
  undetected because the date field sits near the row's genuine head -
  validating a row reader by checking a field near the start of the
  row won't catch this class of bug.
- Shifted-window controls (declare a gate valid if `row±1` emits zero
  matches) don't discriminate on this format: `row+1` and `row-1` both
  emitted tens of thousands of exact-identity matches, because a
  one-step shift lands on a neighbouring row of the same parent, which
  is contiguous by construction. `±32`/`±64`/`±137` were found to
  actually discriminate; `±1`/`±2` are weak by construction and passing
  them proves little.
- Object identifiers on this file sit on a minimum-gap-3 lattice - two
  distinct objects can't occupy positions 1 or 2 apart. Cheap to assert
  as a self-check on any reader's output regardless of what else it
  decodes; caught a mis-anchored population that otherwise looked like
  valid output.
- No fixed byte offset was found that resolves line-level amount /
  quantity / rate values: apparent hits were duplicate-line or
  constant-value coincidences. Require ≥ 3 *distinct* observed values
  before trusting a fixed-offset anchor for a money field.

## 9. Change log

- **2026-04-19 · C.1-C.4** - Initial specification: corpus survey,
  4 KiB page size, `0xDA7ABA5E` magic, version triple `{3, 201, 12}`,
  plaintext collation block, conservation map of the first 64 bytes
  of the superblock.
- **2026-04-19 · C.5-C.7** - Universal per-page CRC-32 footer
  (456 521 / 456 521 pages pass). Engine fingerprinted as SAP SQL
  Anywhere 17.0.4 build 2182 via the rolling copyright string at
  page-0 offsets 0x400..0xFFC. Secondary page-0 structure block at
  0x2BC identified.
- **2026-04-19 · C.8-C.9** - Pairwise file comparison shows the
  per-(page, offset) ciphertext is **file-independent** (14 % of
  pages byte-identical across unrelated files; XOR residue has
  entropy 0.25 bit/byte). Arithmetic-progression residue of the
  form `byte[i] = (S·i + C) mod 256` observed in "empty" data
  pages. Working hypothesis: pages 1..N are plain SAP SQL Anywhere
  17 pages with no encryption layer.
- **2026-04-19 · C.10** - Hashing page 3 of every file partitions the
  corpus into exactly **6 byte-identical template clusters** aligned
  with QB distribution/flavour. Proves the "system" pages are a
  shipped schema image seeded at company-file creation, not
  per-file-keyed ciphertext. See §8a.
- **2026-04-19 · C.11** - 16-byte block analysis across 20 × 50 pages
  finds the most-frequent block on disk is all-zeros and the next
  most-frequent are literal ASCII fragments of the SAP copyright
  string. **Definitively no encryption layer**; §7 rewritten.
- **2026-04-19 · C.12** - Universal 12-byte page trailer at
  `0xFF0..0xFFB` (just before the CRC): `page_type` byte at 0xFF2
  ('E'/'A'/'M'/'H'/'C'/'@'/'I'/'G'), two reserved-zero regions, and
  per-type metadata bytes. Zero invariant failures across 456 409
  pages / 112 files. See §2.2a.
- **2026-04-19 · C.13** - Pages decompose into 8 physical 512-byte
  sectors. For `'C'` / `'H'` / `'M'` pages, the middle 6 sectors
  (3 KiB) are pure arithmetic-progression fill with no information;
  real content lives only in sectors 0 and 7 (~1 KiB). The fill is
  a function of `(page_number, sector_index)` - file-independent - 
  which is consistent with C.8's pairwise-XOR observations. See
  §2.2b.
- **2026-04-19 · C.14** - The AP fill is an **additive keystream**:
  `stored[i] = (base + i·step + plaintext[i]) mod 256`. Subtracting
  the per-sector AP recovers SAP SQL Anywhere plaintext - ASCII
  procedure names (`sp_columns`, `sp_password`, `sp_addmessage`,
  `sp_addlogin`) and a monotonic u16 slot directory on page 11 of
  Rock Castle. §7 rewritten; §2.2c added.
- **2026-04-19 · C.15** - Bulk plaintext extraction. Deobfuscating
  the first 500 type-`E` pages of Rock Castle and filtering for
  printable ASCII runs ≥ 6 chars yields **9 503 unique strings**,
  including the full SAP SQL Anywhere system catalog (`SYSCOLUMN`,
  `SYSINDEX`, `SYSPROCEDURE`, `SYSTABLE`-family, `SYSCATALOG`,
  `SYSFOREIGNKEY`, `SYSJAVACLASS`, ...) **and** QuickBooks-specific
  Java class names (`QBAccountingGroup`, `PayrollGroup`,
  `VerifyPriceRulesOrphanItems`, `VerifySiteItemIdMatches`,
  `emp_Pay_Item_Id_Num`). This corroborates C.14 at corpus scale
  and confirms the payload is a genuine SA 17 database with an
  Intuit schema overlaid.
- **2026-04-19 · C.16** - Catalog + UI pages located. On Rock
  Castle, page 2 (type `A`) is the SA **index catalog** (ISYS*
  names); page 340 (type `E`) holds the SA **system-table list**
  (SYSTABLE, SYSCOLUMN, SYSCATALOG, ...); pages 1328 / 1329 / 1337
  carry QuickBooks **UI strings** - the Home-screen menu for
  Company Center, Customer Center, Create Invoices, Pay Bills,
  Chart of Accounts etc., with references to `qbwin32.dll` and
  `qbw:centers?...` URLs. Row-data pages for QB entities begin at
  pn ≈ 1289.
- **2026-04-19 · C.17** - Slotted-page directories parsed.
  The descending u16 row-offset array is located
  on deobfuscated SAP catalog pages even when the array is odd-aligned
  and preceded by a zero sentinel. Verified on Rock Castle:
  page 2 (`A`) has 39 slots, page 11 (`E`) has 124 slots, and page
  340 (`E`) has 44 slots with 2 deleted entries. The prelude bytes
  immediately before the array contain the minimum row offset and the
  slot count, but other fields remain unidentified.
- **2026-04-19 · C.18** - SYSTABLE row tag identified and catalog
  scanned. A scan extracts `(table_id, name)` pairs
  from every deobfuscated `E` page matching the invariant tag
  `b1 0d 19 0d 00 00 00 00` preceded by `05 00 00 00` and the row
  `table_id u32_LE`. On `B22_Sample.qbw` the scan recovers 114
  unique tables spread across 10 pages - all SA system/diagnostic
  catalog, no QuickBooks user tables. On two other files in the
  corpus (`B22_Chapter 3`, `B22_Chapter 5`) the tag appears on zero
  pages because `fill_overlay.recover_base` misfires on data-dense
  sectors. Page-walking to QB user tables is blocked on C.19.
  `fill_overlay.recover_base` also rewritten from O(256·n) to O(n)
  via a residue histogram - ~40× speed-up on full-corpus scans.
