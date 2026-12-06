"""The Blacklist trainer: fine-tunes S1-S5 and the scorer, exports ONNX, registers candidates.

The interface with the Rust side is `train/CONTRACT.md`. Modules that the unit
tests cover (`hashing`, `labels`, `examples`, `bio`, `calibration`, `metrics`,
`manifest`, `config`) import only the standard library and numpy; torch,
transformers, onnx and lightgbm are imported lazily by the modules that need
them.
"""

__version__ = "0.1.0"
