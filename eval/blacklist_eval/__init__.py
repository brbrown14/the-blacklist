"""Offline evaluation harness of The Blacklist (docs/07-evaluation-gold-set).

Python measures and reports; it never re-implements pipeline logic (E-01).
The Rust harness (`bb-cli eval …`) writes a run directory; this package reads
it together with a reference snapshot and produces `metrics.json`,
`report.md` and gate results.
"""

__version__ = "0.1.0"

#: Version of the `metrics.json` / `gate.json` / baseline file layouts.
SCHEMA_VERSION = 1
