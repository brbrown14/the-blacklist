"""The one place that invokes the Rust operator CLI (`bb-cli eval …`).

Contract assumed of `bb-cli` (also listed in `eval/README.md`):

- the global flag `--json` makes a command print exactly one JSON object as
  the last non-empty line of stdout; logs go to stderr;
- exit status 0 on success, non-zero otherwise;
- the `eval` profile is selected with `BB_PROFILE=eval` (fixed clock and
  seeds, database `bb_eval`, no outbound fetch). `eval churn` reads the main
  database through a read-only role and is run with the caller's profile.

Commands used, with the JSON each must print:

    bb-cli --json eval run --ref <snapshot> --split <split> --models active|<models.json>
           --provider gpu-fp32|cpu-int8 --stages all|retrieve|chain|score
           [--candidate <stage>@<version>] [--resume <run_id>]
        → {"run_id": "…", "run_dir": "…"}
    bb-cli --json eval parity --stage <stage> --version <version>
        → {"stage": "s3", "version": "…", "n": 1200, "agree": 1195,
           "spans_n": 300, "spans_identical": 297}          (span fields: S2 only)
    bb-cli --json eval churn --candidate <stage>@<version>
        → {"candidate": "…", "sampled": 2412, "changed": 17, "touching_134": 0,
           "changes": [{"entity_id": "…", "from": 2, "to": 0}]}
    bb-cli --json eval teacher --set teacher-ci --mode recorded|record|live
        → {"run_dir": "…", "teacher_version": "…", "calls": 200, "misses": 0,
           "schema_failures": 0}
"""

from __future__ import annotations

import json
import os
import subprocess
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from blacklist_eval import constants as C


class BbCliError(RuntimeError):
    """`bb-cli` failed or printed something unexpected."""


@dataclass(frozen=True)
class CliCall:
    """One finished invocation, kept for `orchestration.json`."""

    argv: list[str]
    profile: str | None
    returncode: int
    duration_s: float
    output: dict[str, Any]


@dataclass
class BbCli:
    """Adapter around the `bb-cli` binary."""

    binary: str = field(default_factory=lambda: os.environ.get("BB_CLI", "bb-cli"))
    cwd: Path | None = None
    timeout_s: float | None = None
    calls: list[CliCall] = field(default_factory=list)

    def _run(self, args: list[str], *, profile: str | None = "eval") -> dict[str, Any]:
        argv = [self.binary, "--json", *args]
        env = dict(os.environ)
        if profile is not None:
            env["BB_PROFILE"] = profile
        started = time.monotonic()
        try:
            proc = subprocess.run(
                argv,
                cwd=self.cwd,
                env=env,
                capture_output=True,
                text=True,
                timeout=self.timeout_s,
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired) as exc:
            raise BbCliError(f"{' '.join(argv)}: {exc}") from exc
        duration = time.monotonic() - started
        if proc.returncode != 0:
            tail = "\n".join(proc.stderr.strip().splitlines()[-20:])
            raise BbCliError(f"{' '.join(argv)} exited with {proc.returncode}:\n{tail}")
        lines = [line for line in proc.stdout.splitlines() if line.strip()]
        try:
            output = json.loads(lines[-1]) if lines else None
        except json.JSONDecodeError:
            output = None
        if not isinstance(output, dict):
            raise BbCliError(
                f"{' '.join(argv)}: expected one JSON object as the last line of stdout"
            )
        self.calls.append(CliCall(argv, profile, proc.returncode, duration, output))
        return output

    def eval_run(
        self,
        *,
        ref: str,
        split: str,
        models: str = "active",
        provider: str = "cpu-int8",
        stages: str = "all",
        candidate: str | None = None,
        resume: str | None = None,
    ) -> Path:
        """Runs the pipeline with pinned model versions; returns the run directory."""
        if provider not in C.PROVIDERS:
            raise ValueError(f"provider must be one of {C.PROVIDERS}")
        if stages not in C.RUN_STAGES:
            raise ValueError(f"stages must be one of {C.RUN_STAGES}")
        args = [
            "eval",
            "run",
            "--ref",
            ref,
            "--split",
            split,
            "--models",
            models,
            "--provider",
            provider,
            "--stages",
            stages,
        ]
        if candidate:
            args += ["--candidate", candidate]
        if resume:
            args += ["--resume", resume]
        output = self._run(args)
        run_dir = output.get("run_dir")
        if not isinstance(run_dir, str) or not isinstance(output.get("run_id"), str):
            raise BbCliError("eval run: output needs run_id and run_dir")
        path = Path(run_dir)
        if not path.is_absolute() and self.cwd is not None:
            path = self.cwd / path
        return path

    def eval_parity(self, *, stage: str, version: str) -> dict[str, Any]:
        """INT8 vs FP32 argmax agreement on the validation split (P4)."""
        return self._run(["eval", "parity", "--stage", stage, "--version", version])

    def eval_churn(self, *, candidate: str) -> dict[str, Any]:
        """Dry-run re-score on the live database, read-only (P5)."""
        return self._run(["eval", "churn", "--candidate", candidate], profile=None)

    def eval_teacher(
        self, *, set_name: str = "teacher-ci", mode: str = "recorded"
    ) -> dict[str, Any]:
        """Runs the teacher on the fixed chunk set (Gate T, Gate A replay)."""
        if mode not in ("recorded", "record", "live"):
            raise ValueError("mode must be recorded, record or live")
        return self._run(["eval", "teacher", "--set", set_name, "--mode", mode])
