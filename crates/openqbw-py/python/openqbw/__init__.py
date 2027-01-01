"""Read QuickBooks company files (.qbw).

A limited reader: it returns the table catalog and audit-trail records. On the
files checked, line items and transaction headers come from the abmc_audit_*
tables. They are audit history, including earlier versions of transactions, not
a ledger; do not total them.

>>> import openqbw
>>> reader = openqbw.open("mybooks.qbw")           # doctest: +SKIP
>>> lines = reader.line_items()                      # doctest: +SKIP
>>> lines.rejected, lines.warnings                   # doctest: +SKIP
"""

from ._errors import (
    ContentError,
    FormatError,
    OpenQBWError,
    OpenQBWIOError,
    OpenQBWWarning,
    RecordError,
)
from ._openqbw import (
    Index,
    LineItem,
    open,
    Reader,
    ReadWarning,
    Rejected,
    ScanReport,
    Table,
    Transaction,
    __version__,
)

__all__ = [
    "ContentError",
    "FormatError",
    "Index",
    "LineItem",
    "OpenQBWError",
    "OpenQBWIOError",
    "OpenQBWWarning",
    "ReadWarning",
    "Reader",
    "RecordError",
    "Rejected",
    "ScanReport",
    "Table",
    "Transaction",
    "__version__",
    "open",
]
