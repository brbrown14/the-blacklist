# blacklist-train

Offline training, teacher sampling helpers, chain fine-tuning, ONNX export and
calibration for The Blacklist. Runs only in the `bb-trainer` container; never on
the run-time path. See `docs/07-evaluation-gold-set/implementation-plan.md`.

```bash
uv sync
uv run pytest
```
