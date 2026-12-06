"""`python -m blacklist_train <stage>` (the trainer image's entry point)."""

import sys

from .cli import main

if __name__ == "__main__":
    sys.exit(main())
