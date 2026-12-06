"""Command line of the trainer: `python -m blacklist_train <stage> [--standalone] [--dry-run]`.

`bb-gpu-agent` starts it as `docker compose --profile train run --rm trainer <stage>`.
"""

from __future__ import annotations

import argparse
import logging
import signal
import sys
from collections.abc import Sequence

from . import __version__
from .errors import Terminated
from .labels import STAGES


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        prog="blacklist_train",
        description="Train one stage of The Blacklist's chain (or the scorer) and register the candidate.",
    )
    p.add_argument("stage", choices=STAGES, help="stage to train")
    p.add_argument(
        "--standalone",
        action="store_true",
        help="train without a train_run row (manual training; then run `bb-cli model evaluate <version>`)",
    )
    p.add_argument(
        "--dry-run",
        action="store_true",
        help="load the data and print the counts; no training, no upload, no database write",
    )
    p.add_argument(
        "--force",
        action="store_true",
        help="train even when the data and settings equal those of the newest registered version",
    )
    p.add_argument("-v", "--verbose", action="store_true", help="debug logging")
    p.add_argument("--version", action="version", version=f"blacklist-train {__version__}")
    return p


def _on_signal(signum, _frame):
    raise Terminated(f"signal {signal.Signals(signum).name}")


def main(argv: Sequence[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    logging.basicConfig(
        level=logging.DEBUG if args.verbose else logging.INFO,
        format="%(asctime)s %(levelname)s %(name)s: %(message)s",
        stream=sys.stderr,
    )
    # `docker stop` sends SIGTERM and waits 60 s: enough to mark the run failed.
    signal.signal(signal.SIGTERM, _on_signal)

    from .config import load_settings
    from .pipeline import run

    return run(
        args.stage, load_settings(), standalone=args.standalone, dry_run=args.dry_run, force=args.force
    )


if __name__ == "__main__":
    sys.exit(main())
