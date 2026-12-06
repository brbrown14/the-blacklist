"""Postgres access as role `bb_trainer` (CONTRACT.md sections 1, 4 and 7).

psycopg 3. UNVERIFIED (written from memory, not run): `psycopg.connect(...,
autocommit=True, row_factory=dict_row)`, `conn.transaction()`, the `Jsonb`
wrapper, automatic decoding of `jsonb` columns to Python objects, and
`psycopg.errors.UniqueViolation`.

The trainer reads only what the contract grants. The sealed `test` split and
the `gate` hold-out are excluded in SQL and checked again on every row.
"""

from __future__ import annotations

import logging
import threading
from typing import Any

from .errors import SealedSplit

log = logging.getLogger(__name__)

ERROR_MAX = 500  # train_run.error is a short message


def connect(url: str):
    import psycopg
    from psycopg.rows import dict_row

    return psycopg.connect(url, autocommit=True, row_factory=dict_row, application_name="bb-trainer")


# ------------------------------------------------------------------ train_run


def find_requested_run(conn, stage: str) -> dict[str, Any] | None:
    """The newest `requested` run of the stage, or None."""
    return conn.execute(
        "SELECT id::text AS id, stage, status, params FROM train_run "
        "WHERE stage = %s AND status = 'requested' ORDER BY requested_at DESC LIMIT 1",
        (stage,),
    ).fetchone()


def claim_run(conn, run_id: str) -> bool:
    """requested -> running. False when another process got there first."""
    cur = conn.execute(
        "UPDATE train_run SET status = 'running', started_at = now(), heartbeat_at = now() "
        "WHERE id = %s::uuid AND status = 'requested'",
        (run_id,),
    )
    return cur.rowcount == 1


def heartbeat(conn, run_id: str) -> bool:
    """Sets `heartbeat_at`. False when the run is no longer `running`."""
    cur = conn.execute(
        "UPDATE train_run SET heartbeat_at = now() WHERE id = %s::uuid AND status = 'running'", (run_id,)
    )
    return cur.rowcount == 1


def finish_run(conn, run_id: str, status: str, error: str | None = None) -> bool:
    """running -> failed | skipped. (`succeeded` is set by `register_candidate`, with the model row.)"""
    if status not in ("failed", "skipped"):
        raise ValueError(status)
    cur = conn.execute(
        "UPDATE train_run SET status = %s, error = %s, finished_at = now(), heartbeat_at = now() "
        "WHERE id = %s::uuid AND status = 'running'",
        (status, (error or "")[:ERROR_MAX] or None, run_id),
    )
    return cur.rowcount == 1


class Heartbeat(threading.Thread):
    """Keeps `train_run.heartbeat_at` fresh from its own connection.

    `lost` is set when the row is no longer `running` (the worker closed the
    run): the trainer must then stop and must not register a model.
    """

    def __init__(self, url: str, run_id: str, interval_secs: float = 60.0):
        super().__init__(name="heartbeat", daemon=True)
        self.url, self.run_id, self.interval = url, run_id, interval_secs
        self.lost = threading.Event()
        self._halt = threading.Event()

    def run(self) -> None:
        conn = None
        while not self._halt.wait(self.interval):
            try:
                if conn is None or conn.closed:
                    conn = connect(self.url)
                if not heartbeat(conn, self.run_id):
                    log.error("train_run %s is no longer running; stopping", self.run_id)
                    self.lost.set()
                    break
            except Exception as e:  # noqa: BLE001 - database briefly away: try again at the next tick
                log.warning("heartbeat failed: %s", e)
                try:
                    if conn is not None:
                        conn.close()
                except Exception:  # noqa: BLE001, S110
                    pass
                conn = None
        if conn is not None:
            try:
                conn.close()
            except Exception:  # noqa: BLE001, S110
                pass

    def stop(self) -> None:
        self._halt.set()


# -------------------------------------------------------------- model_version


def model_version_exists(conn, version: str) -> bool:
    return (
        conn.execute("SELECT 1 AS x FROM model_version WHERE version = %s", (version,)).fetchone() is not None
    )


def latest_data_manifest(conn, role: str) -> Any:
    """`data_manifest` of the newest registered version of a role, or None."""
    row = conn.execute(
        "SELECT data_manifest FROM model_version WHERE role = %s ORDER BY created_at DESC LIMIT 1", (role,)
    ).fetchone()
    return row["data_manifest"] if row else None


def register_candidate(
    conn,
    *,
    run_id: str | None,
    role: str,
    version: str,
    base_checkpoint: str,
    sha256: dict[str, Any],
    artefact_prefix: str,
    metrics: dict[str, Any],
    data_manifest: dict[str, Any],
    teacher_version: str | None,
) -> str:
    """Inserts the `model_version` row and closes the run as `succeeded`, in one transaction.

    Returns `registered`, `duplicate` (the version already exists) or `lost`
    (the run is no longer `running`; nothing was inserted). A trigger forces
    `status = 'candidate'` for this role.
    """
    import psycopg
    from psycopg.types.json import Jsonb

    class _Lost(Exception):
        pass

    try:
        with conn.transaction():
            conn.execute(
                "INSERT INTO model_version (id, role, version, base_checkpoint, sha256, artefact_prefix, "
                "metrics, data_manifest, teacher_version) "
                "VALUES (gen_random_uuid(), %s, %s, %s, %s, %s, %s, %s, %s)",
                (
                    role,
                    version,
                    base_checkpoint,
                    Jsonb(sha256),
                    artefact_prefix,
                    Jsonb(metrics),
                    Jsonb(data_manifest),
                    teacher_version,
                ),
            )
            if run_id is not None:
                cur = conn.execute(
                    "UPDATE train_run SET status = 'succeeded', model_version = %s, error = NULL, "
                    "finished_at = now(), heartbeat_at = now() WHERE id = %s::uuid AND status = 'running'",
                    (version, run_id),
                )
                if cur.rowcount != 1:
                    raise _Lost()  # rolls the insert back
    except psycopg.errors.UniqueViolation:
        return "duplicate"
    except _Lost:
        return "lost"
    return "registered"


# -------------------------------------------------------------- training data

_NOT_IN_OTHER_SPLIT = (
    "NOT EXISTS (SELECT 1 FROM ref_group_member m JOIN ref_group g ON g.id = m.group_id "
    "WHERE m.entity_id = tl.entity_id AND g.split::text <> ALL(%(allowed)s::text[]))"
)


def fetch_teacher_rows(conn, input_format: str, split: str) -> list[dict[str, Any]]:
    """`train_label` rows of one `located.split` (`train` or `tune`), with the chunk text.

    Rows of entities whose reference group is `val` or `test` are left out of
    `train` (CONTRACT.md section 4.5; the NOT EXISTS form is the contract's
    LEFT JOIN without duplicate rows). `tune` rows only exclude `test` groups.
    The `gate` split is never requested.
    """
    if split not in ("train", "tune"):
        raise SealedSplit(f"the trainer must not read teacher split {split!r}")
    allowed = ["train"] if split == "train" else ["train", "val"]
    rows = conn.execute(
        "SELECT tl.id::text AS id, tl.chunk_id::text AS chunk_id, tl.entity_id::text AS entity_id, "
        "tl.status::text AS status, tl.stream::text AS stream, tl.lang, tl.teacher_version, tl.located, "
        "c.text AS text "
        "FROM train_label tl JOIN chunk c ON c.id = tl.chunk_id "
        "WHERE tl.status::text IN ('kept', 'negative') "
        "AND tl.located->>'v' = '1' "
        "AND tl.located->>'input_format' = %(fmt)s "
        "AND tl.located->>'split' = %(split)s "
        f"AND {_NOT_IN_OTHER_SPLIT} "
        "ORDER BY tl.id",
        {"fmt": input_format, "split": split, "allowed": allowed},
    ).fetchall()
    for r in rows:
        got = (r.get("located") or {}).get("split")
        if got != split:
            raise SealedSplit(f"train_label {r['id']} has split {got!r}, asked for {split!r}")
    return rows


def _check_ref_split(rows: list[dict[str, Any]], what: str) -> list[dict[str, Any]]:
    for r in rows:
        if r.get("split") not in ("train", "val"):
            raise SealedSplit(f"{what} returned a row of split {r.get('split')!r}")
    return rows


def fetch_click_rows(conn) -> list[dict[str, Any]]:
    """`ref_example_trainable` rows (train and val) with the chunk text."""
    rows = conn.execute(
        "SELECT e.claim_id::text AS claim_id, e.entity_id::text AS entity_id, e.chunk_id::text AS chunk_id, "
        "e.lang, e.decision::text AS decision, e.reason_code, e.labels, e.inputs, "
        "e.review_action_id::text AS review_action_id, e.group_id::text AS group_id, e.split::text AS split, "
        "c.text AS text "
        "FROM ref_example_trainable e JOIN chunk c ON c.id = e.chunk_id "
        "WHERE e.split::text IN ('train', 'val') ORDER BY e.claim_id"
    ).fetchall()
    return _check_ref_split(rows, "ref_example_trainable")


def fetch_band_rows(conn) -> list[dict[str, Any]]:
    """`ref_band_trainable` rows (train and val).

    `origin`, `system_tier` and `hard_negative` are not selected: they must not
    reach the scorer (docs/07 scorer-training.md, leakage controls).
    """
    rows = conn.execute(
        "SELECT entity_id::text AS entity_id, tier, features, group_id::text AS group_id, split::text AS split "
        "FROM ref_band_trainable WHERE split::text IN ('train', 'val') ORDER BY entity_id"
    ).fetchall()
    return _check_ref_split(rows, "ref_band_trainable")
