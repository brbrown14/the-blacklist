"""Fine-tuning of S1-S5 from the base checkpoint (PyTorch, FP32 only).

A plain training loop instead of `transformers.Trainer`: per-example weights
(clicks count `click_weight` times), masked token losses for S2, two heads for
S3, a wall-clock budget and the run's stop signal are simpler to get right
here than through Trainer callbacks whose API could not be checked.

GTX 1080 Ti (Pascal, 11 GB): FP32 throughout. There is no autocast, no
GradScaler and no `.half()` in this package, and none may be added; small
batches with gradient accumulation keep 512-token windows inside 11 GB.

UNVERIFIED (from memory, not run): `AutoConfig/AutoModel*.from_pretrained` on a
local directory with `num_labels` / `ignore_mismatched_sizes`, the `.classifier`
attribute of the mDeBERTa sequence-classification model being one `nn.Linear`,
and the memory figures above.
"""

from __future__ import annotations

import logging
import math
import random
import time
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Any

import numpy as np

from . import labels as L
from .config import Hyper

log = logging.getLogger(__name__)


def set_seed(seed: int) -> None:
    import torch

    random.seed(seed)
    np.random.seed(seed % (2**32))
    torch.manual_seed(seed)
    torch.cuda.manual_seed_all(seed)
    torch.backends.cudnn.deterministic = True
    torch.backends.cudnn.benchmark = False


def pick_device(wanted: str = ""):
    import torch

    if wanted:
        return torch.device(wanted)
    if torch.cuda.is_available():
        return torch.device("cuda")
    log.warning("CUDA is not available: training on the CPU (slow)")
    return torch.device("cpu")


def build_model(stage: str, base_dir: str):
    """The stage's network. `forward(input_ids, attention_mask)` returns one logits tensor per head."""
    import torch
    from torch import nn
    from transformers import (
        AutoConfig,
        AutoModel,
        AutoModelForSequenceClassification,
        AutoModelForTokenClassification,
    )

    class SingleHead(nn.Module):
        def __init__(self, hf):
            super().__init__()
            self.hf = hf

        def forward(self, input_ids, attention_mask):
            out = self.hf(input_ids=input_ids, attention_mask=attention_mask, return_dict=True)
            return (out.logits,)

    class TwoHead(nn.Module):
        """S3: one encoder, a claim-type head and a polarity head on the first token."""

        def __init__(self, backbone, n_type: int, n_polarity: int):
            super().__init__()
            hidden = backbone.config.hidden_size
            self.backbone = backbone
            self.dropout = nn.Dropout(0.1)
            self.dense = nn.Linear(hidden, hidden)
            self.type_head = nn.Linear(hidden, n_type)
            self.polarity_head = nn.Linear(hidden, n_polarity)

        def forward(self, input_ids, attention_mask):
            out = self.backbone(input_ids=input_ids, attention_mask=attention_mask, return_dict=True)
            h = self.dropout(out.last_hidden_state[:, 0])
            h = self.dropout(torch.tanh(self.dense(h)))
            return self.type_head(h), self.polarity_head(h)

    if stage == "s3":
        return TwoHead(AutoModel.from_pretrained(base_dir), len(L.S3_TYPE), len(L.S3_POLARITY))
    if stage == "s2":
        return SingleHead(
            AutoModelForTokenClassification.from_pretrained(
                base_dir, num_labels=len(L.S2), ignore_mismatched_sizes=True
            )
        )
    labels = L.HEADS[stage][0][2]
    hf = AutoModelForSequenceClassification.from_pretrained(
        base_dir, num_labels=len(labels), ignore_mismatched_sizes=True
    )
    if stage == "s5":
        # The base checkpoint is already an NLI model. Keep its head, but make
        # sure its rows are in the contract's label order.
        base = AutoConfig.from_pretrained(base_dir)
        id2label = {int(k): str(v).lower() for k, v in (base.id2label or {}).items()}
        base_labels = [id2label.get(i, "") for i in range(len(id2label))]
        if base_labels == list(labels):
            log.info("s5: the base NLI head already has the contract's label order")
        elif sorted(base_labels) == sorted(labels) and isinstance(getattr(hf, "classifier", None), nn.Linear):
            perm = torch.tensor([base_labels.index(name) for name in labels])
            with torch.no_grad():
                hf.classifier.weight.copy_(hf.classifier.weight[perm].clone())
                hf.classifier.bias.copy_(hf.classifier.bias[perm].clone())
            log.info("s5: reordered the base NLI head from %s", base_labels)
        else:
            log.warning(
                "s5: base NLI labels %s do not match %s; the head starts as loaded", base_labels, labels
            )
    return SingleHead(hf)


def _collate(batch: Sequence[dict[str, Any]], stage: str, pad_id: int, device):
    import torch

    width = max(len(f["ids"]) for f in batch)
    n = len(batch)
    ids = torch.full((n, width), pad_id, dtype=torch.long)
    mask = torch.zeros((n, width), dtype=torch.long)
    for i, f in enumerate(batch):
        ids[i, : len(f["ids"])] = torch.tensor(f["ids"], dtype=torch.long)
        mask[i, : len(f["ids"])] = 1
    weights = torch.tensor([float(f["weight"]) for f in batch], dtype=torch.float32)
    if stage == "s2":
        tags = torch.full((n, width), L.IGNORE, dtype=torch.long)
        for i, f in enumerate(batch):
            tags[i, : len(f["tags"])] = torch.tensor(f["tags"], dtype=torch.long)
        targets = [tags]
    else:
        targets = [
            torch.tensor([f["y"][head] for f in batch], dtype=torch.long) for head, _o, _l in L.HEADS[stage]
        ]
    return ids.to(device), mask.to(device), [t.to(device) for t in targets], weights.to(device)


def _weighted_loss(logits, y, w):
    """Weighted mean cross-entropy; rows (or tokens) labelled IGNORE do not count."""
    import torch.nn.functional as F

    if logits.dim() == 3:  # [batch, seq, tags]
        per_token = F.cross_entropy(logits.transpose(1, 2), y, reduction="none", ignore_index=L.IGNORE)
        valid = (y != L.IGNORE).float()
        per_row = (per_token * valid).sum(1) / valid.sum(1).clamp(min=1.0)
        has = (valid.sum(1) > 0).float()
    else:
        per_row = F.cross_entropy(logits, y, reduction="none", ignore_index=L.IGNORE)
        has = (y != L.IGNORE).float()
    return (per_row * w * has).sum() / (w * has).sum().clamp(min=1e-8)


def _batch_loss(model, batch):
    ids, mask, targets, weights = batch
    outputs = model(ids, mask)
    loss = None
    for logits, y in zip(outputs, targets):
        part = _weighted_loss(logits.float(), y, weights)
        loss = part if loss is None else loss + part
    return loss


def _length_batches(features: Sequence[dict[str, Any]], batch_size: int) -> list[list[int]]:
    order = sorted(range(len(features)), key=lambda i: len(features[i]["ids"]))
    return [order[i : i + batch_size] for i in range(0, len(order), batch_size)]


def evaluate_loss(
    model, stage: str, features: Sequence[dict[str, Any]], pad_id: int, device, batch_size: int
) -> float:
    import torch

    if not features:
        return float("nan")
    model.eval()
    total, n = 0.0, 0
    with torch.no_grad():
        for idx in _length_batches(features, batch_size):
            batch = _collate([features[i] for i in idx], stage, pad_id, device)
            total += float(_batch_loss(model, batch)) * len(idx)
            n += len(idx)
    return total / max(n, 1)


def predict(
    model, stage: str, features: Sequence[dict[str, Any]], pad_id: int, device, batch_size: int
) -> dict[str, list[np.ndarray]]:
    """Logits per ONNX output name, one array per feature (`[n_labels]`, or `[tokens, n_tags]` for S2)."""
    import torch

    names = [out for _h, out, _l in L.HEADS[stage]]
    result: dict[str, list[Any]] = {name: [None] * len(features) for name in names}
    model.eval()
    with torch.no_grad():
        for idx in _length_batches(features, batch_size):
            ids, mask, _t, _w = _collate([features[i] for i in idx], stage, pad_id, device)
            outputs = model(ids, mask)
            for name, logits in zip(names, outputs):
                arr = logits.float().cpu().numpy()
                for row, i in enumerate(idx):
                    result[name][i] = arr[row, : len(features[i]["ids"])] if stage == "s2" else arr[row]
    return result


def fit(
    model,
    stage: str,
    train: Sequence[dict[str, Any]],
    val: Sequence[dict[str, Any]],
    pad_id: int,
    hyper: Hyper,
    seed: int,
    device,
    checkpoint: Path,
    deadline: float,
    check_stop: Callable[[], None],
) -> dict[str, Any]:
    """Trains `model` in place and leaves the best epoch's weights loaded.

    Early stopping on the weighted validation loss (`val` may be empty: then
    all epochs run and the last one is kept). `deadline` is a `time.monotonic()`
    value after which no further optimiser step is started. `check_stop` is
    called regularly and raises to abort the run.
    """
    import torch

    lr = hyper.lr if stage != "s5" else min(hyper.lr, 1e-5)  # the NLI base is already close to the task
    decay, no_decay = [], []
    for name, p in model.named_parameters():
        if not p.requires_grad:
            continue
        (no_decay if p.dim() < 2 or "LayerNorm" in name or "layer_norm" in name else decay).append(p)
    optimiser = torch.optim.AdamW(
        [{"params": decay, "weight_decay": hyper.weight_decay}, {"params": no_decay, "weight_decay": 0.0}],
        lr=lr,
    )
    steps_per_epoch = math.ceil(math.ceil(len(train) / hyper.batch_size) / hyper.grad_accum)
    total_steps = max(1, steps_per_epoch * hyper.epochs)
    warmup = max(1, int(total_steps * hyper.warmup_ratio))

    def schedule(step: int) -> float:
        if step < warmup:
            return (step + 1) / warmup
        return max(0.0, (total_steps - step) / max(1, total_steps - warmup))

    scheduler = torch.optim.lr_scheduler.LambdaLR(optimiser, schedule)
    rng = random.Random(seed)
    model.to(device)
    history: list[dict[str, float]] = []
    best_loss, best_epoch, bad_epochs, out_of_time = math.inf, -1, 0, False
    started = time.monotonic()

    for epoch in range(hyper.epochs):
        model.train()
        order = list(range(len(train)))
        rng.shuffle(order)
        batches = [order[i : i + hyper.batch_size] for i in range(0, len(order), hyper.batch_size)]
        optimiser.zero_grad(set_to_none=True)
        running, seen = 0.0, 0
        for b, idx in enumerate(batches):
            if b % 20 == 0:
                check_stop()
                if time.monotonic() > deadline:
                    out_of_time = True
                    break
            batch = _collate([train[i] for i in idx], stage, pad_id, device)
            loss = _batch_loss(model, batch)
            if not torch.isfinite(loss):
                raise RuntimeError(f"non-finite training loss in epoch {epoch}, batch {b}")
            (loss / hyper.grad_accum).backward()
            running += float(loss) * len(idx)
            seen += len(idx)
            if (b + 1) % hyper.grad_accum == 0 or b + 1 == len(batches):
                torch.nn.utils.clip_grad_norm_(model.parameters(), hyper.max_grad_norm)
                optimiser.step()
                scheduler.step()
                optimiser.zero_grad(set_to_none=True)
            if b % 200 == 0:
                log.info("epoch %d batch %d/%d loss %.4f", epoch, b, len(batches), running / max(seen, 1))
        check_stop()
        val_loss = evaluate_loss(model, stage, val, pad_id, device, hyper.eval_batch_size)
        history.append({"epoch": epoch, "train_loss": running / max(seen, 1), "val_loss": val_loss})
        log.info("epoch %d done: train loss %.4f, val loss %.4f", epoch, running / max(seen, 1), val_loss)
        if not val or val_loss < best_loss:
            best_loss, best_epoch, bad_epochs = val_loss, epoch, 0
            torch.save(model.state_dict(), checkpoint)
        else:
            bad_epochs += 1
        if out_of_time:
            log.warning("training time budget used up in epoch %d; keeping the best epoch so far", epoch)
            break
        if val and bad_epochs >= hyper.patience:
            log.info("early stop after epoch %d", epoch)
            break

    if best_epoch < 0:
        raise RuntimeError("no epoch finished")
    model.load_state_dict(torch.load(checkpoint, map_location=device))
    checkpoint.unlink(missing_ok=True)
    return {
        "epochs": history,
        "best_epoch": best_epoch,
        "best_val_loss": None if math.isnan(best_loss) or math.isinf(best_loss) else best_loss,
        "stopped_for_time": out_of_time,
        "train_seconds": round(time.monotonic() - started, 1),
        "learning_rate": lr,
        "effective_batch_size": hyper.batch_size * hyper.grad_accum,
        "optimiser_steps_planned": total_steps,
        "device": str(device),
        "precision": "fp32",
    }
