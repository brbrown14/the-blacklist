#!/usr/bin/env python3
"""bb-gpu-agent: the host side of GPU mode switching.

The worker's GPU scheduler writes what it wants to `gpu_mode.desired` and
never starts containers (no container has the Docker socket). This service
runs on the host, starts or stops the `teacher` and `trainer` Compose
services, and writes `gpu_mode.actual`.

Protocol (table `gpu_mode`, one row; NOTIFY channel `bb_gpu_mode`):

  desired = inference  stop `teacher`, remove any `trainer` run,
                       set actual = inference.
  desired = teacher    make sure no trainer runs, `up -d teacher`, wait for
                       its health check, set actual = teacher.
  desired = training   stop `teacher`, set actual = training. Then, while
                       the mode holds: for each job with kind `model.train`
                       and status `running`, once per job id, run
                         docker compose --profile train run --rm trainer <stage>
                       (<stage> = payload->>'stage') and, when it exits, write
                         gpu_mode.note = 'trainer job=<id> stage=<stage> exit=<code>'
                       and NOTIFY bb_gpu_mode, 'trainer_exit'.

  Every write to `actual` is followed by NOTIFY bb_gpu_mode, 'actual'.
  A failed switch leaves `actual` unchanged; the worker withdraws its request
  after gpu.agent_timeout_secs.

UNVERIFIED: this contract was written before the worker's `model.train`
handler and the trainer package existed; align the three before first use
(see deploy/README.md, open items). Never run.

Database access: `docker compose exec -T postgres psql` as bb_worker over the
container's local socket (trust authentication inside the container), so the
agent holds no database password.

Standard library only. Configuration: environment (see gpu-agent.env.example).
"""

from __future__ import annotations

import os
import re
import shlex
import signal
import subprocess
import sys
import time

REPO_DIR = os.environ.get("BLACKLIST_REPO_DIR", "/opt/the-blacklist")
COMPOSE = shlex.split(
    os.environ.get("BLACKLIST_COMPOSE", "docker compose --env-file .env -f deploy/docker-compose.yml")
)
TEXTFILE_DIR = os.environ.get("BLACKLIST_TEXTFILE_DIR", "/srv/blacklist/textfile")
POLL_SECS = float(os.environ.get("GPU_AGENT_POLL_SECS", "5"))
TEACHER_READY_SECS = int(os.environ.get("GPU_AGENT_TEACHER_READY_SECS", "240"))
TRAIN_MAX_SECS = int(os.environ.get("GPU_AGENT_TRAIN_MAX_MINUTES", "240")) * 60
DB_USER = os.environ.get("GPU_AGENT_DB_USER", "bb_worker")
DB_NAME = os.environ.get("GPU_AGENT_DB_NAME", "blacklist")

MODES = ("inference", "teacher", "training")
STAGE_RE = re.compile(r"^[a-z0-9_]{1,32}$")
UUID_RE = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
TRAINER_NAME = "blacklist-trainer-run"

stopping = False
switch_failed = {m: 0 for m in MODES}
trainer_runs = {"ok": 0, "failed": 0, "timeout": 0}
last_switch_ts = 0.0


def log(msg: str) -> None:
    print(f"bb-gpu-agent: {msg}", flush=True)


def run(args: list[str], timeout: float | None = 120, stdin: str | None = None) -> subprocess.CompletedProcess:
    return subprocess.run(
        args, cwd=REPO_DIR, input=stdin, capture_output=True, text=True, timeout=timeout, check=False
    )


def compose(*args: str, timeout: float | None = 120) -> subprocess.CompletedProcess:
    return run([*COMPOSE, *args], timeout=timeout)


def psql(sql: str) -> str:
    """Runs one statement batch; returns stdout. Raises on failure."""
    p = run(
        [*COMPOSE, "exec", "-T", "postgres", "psql", "-X", "-At", "-F", "\t",
         "-v", "ON_ERROR_STOP=1", "-U", DB_USER, "-d", DB_NAME],
        timeout=30,
        stdin=sql,
    )
    if p.returncode != 0:
        raise RuntimeError(f"psql failed: {p.stderr.strip()[:300]}")
    return p.stdout.strip()


def sql_str(s: str) -> str:
    return "'" + s.replace("'", "''") + "'"


def read_mode() -> tuple[str, str]:
    out = psql("SELECT desired, actual FROM gpu_mode;")
    desired, actual = out.split("\t")
    if desired not in MODES or actual not in MODES:
        raise RuntimeError(f"unexpected gpu_mode row: {out!r}")
    return desired, actual


def set_actual(mode: str) -> None:
    assert mode in MODES
    psql(
        f"UPDATE gpu_mode SET actual = {sql_str(mode)}, changed_at = now(), "
        f"note = {sql_str('agent: ' + mode)}; NOTIFY bb_gpu_mode, 'actual';"
    )
    global last_switch_ts
    last_switch_ts = time.time()
    log(f"actual = {mode}")


def set_note(note: str, payload: str) -> None:
    psql(f"UPDATE gpu_mode SET note = {sql_str(note[:500])}; NOTIFY bb_gpu_mode, {sql_str(payload)};")


def write_metrics() -> None:
    lines = [
        "# HELP bb_gpu_agent_switch_failed_total GPU mode switches the agent could not complete.",
        "# TYPE bb_gpu_agent_switch_failed_total counter",
    ]
    lines += [f'bb_gpu_agent_switch_failed_total{{to_mode="{m}"}} {n}' for m, n in switch_failed.items()]
    lines += ["# TYPE bb_gpu_agent_trainer_runs_total counter"]
    lines += [f'bb_gpu_agent_trainer_runs_total{{outcome="{o}"}} {n}' for o, n in trainer_runs.items()]
    lines += [
        "# TYPE bb_gpu_agent_last_switch_timestamp_seconds gauge",
        f"bb_gpu_agent_last_switch_timestamp_seconds {int(last_switch_ts)}",
        "# TYPE bb_gpu_agent_heartbeat_timestamp_seconds gauge",
        f"bb_gpu_agent_heartbeat_timestamp_seconds {int(time.time())}",
    ]
    path = os.path.join(TEXTFILE_DIR, "bb_gpu_agent.prom")
    try:
        with open(path + ".tmp", "w", encoding="utf-8") as f:
            f.write("\n".join(lines) + "\n")
        os.replace(path + ".tmp", path)
    except OSError as e:
        log(f"cannot write metrics: {e}")


# ------------------------------------------------------------- containers

def stop_teacher() -> None:
    p = compose("--profile", "teacher", "stop", "-t", "30", "teacher")
    if p.returncode != 0:
        raise RuntimeError(f"stopping teacher failed: {p.stderr.strip()[:300]}")


def remove_trainer() -> None:
    # `rm -f` of a container that does not exist is not an error for us.
    run(["docker", "rm", "-f", TRAINER_NAME], timeout=120)


def start_teacher() -> None:
    p = compose("--profile", "teacher", "up", "-d", "--no-deps", "teacher", timeout=300)
    if p.returncode != 0:
        raise RuntimeError(f"starting teacher failed: {p.stderr.strip()[:300]}")
    deadline = time.time() + TEACHER_READY_SECS
    while time.time() < deadline and not stopping:
        cid = compose("--profile", "teacher", "ps", "-q", "teacher").stdout.strip()
        if cid:
            h = run(["docker", "inspect", "-f", "{{.State.Status}} {{.State.Health.Status}}", cid]).stdout.strip()
            if h == "running healthy":
                return
            if h.startswith(("exited", "dead")):
                raise RuntimeError(f"teacher container is {h}")
        time.sleep(3)
    stop_teacher()
    raise RuntimeError("teacher did not become healthy in time")


def switch(desired: str) -> None:
    log(f"switching to {desired}")
    if desired == "inference":
        stop_teacher()
        remove_trainer()
    elif desired == "teacher":
        remove_trainer()
        start_teacher()
    elif desired == "training":
        stop_teacher()
    set_actual(desired)


# ---------------------------------------------------------------- training

done_jobs: set[str] = set()


def running_train_jobs() -> list[tuple[str, str]]:
    out = psql(
        "SELECT id::text, coalesce(payload->>'stage', '') FROM job "
        "WHERE kind = 'model.train' AND status = 'running' ORDER BY run_at;"
    )
    jobs = []
    for line in out.splitlines():
        job_id, _, stage = line.partition("\t")
        if UUID_RE.match(job_id) and STAGE_RE.match(stage):
            jobs.append((job_id, stage))
        else:
            log(f"ignoring model.train job with unexpected id or stage: {line!r}")
    return jobs


def run_trainer(job_id: str, stage: str) -> None:
    log(f"trainer start: job={job_id} stage={stage}")
    remove_trainer()
    proc = subprocess.Popen(
        [*COMPOSE, "--profile", "train", "run", "--rm", "-T", "--no-deps", "--name", TRAINER_NAME,
         # Not BB_-prefixed: bb-core rejects unknown BB_ variables.
         "-e", f"TRAIN_JOB_ID={job_id}", "trainer", stage],
        cwd=REPO_DIR,
    )
    started = time.time()
    outcome = "ok"
    while proc.poll() is None:
        time.sleep(POLL_SECS)
        write_metrics()
        over_time = time.time() - started > TRAIN_MAX_SECS
        withdrawn = False
        try:
            withdrawn = read_mode()[0] != "training"
        except Exception as e:  # database briefly unavailable: keep training
            log(f"cannot read gpu_mode while training: {e}")
        if over_time or withdrawn or stopping:
            outcome = "timeout" if over_time else "failed"
            log("stopping the trainer: " + ("time limit" if over_time else "mode withdrawn or agent stopping"))
            run(["docker", "stop", "-t", "60", TRAINER_NAME], timeout=180)
            remove_trainer()
            break
    code = proc.wait()
    if outcome == "ok" and code != 0:
        outcome = "failed"
    trainer_runs[outcome] += 1
    done_jobs.add(job_id)
    log(f"trainer exit: job={job_id} stage={stage} exit={code} outcome={outcome}")
    try:
        set_note(f"trainer job={job_id} stage={stage} exit={code}", "trainer_exit")
    except Exception as e:
        log(f"cannot report the trainer exit: {e}")


# --------------------------------------------------------------------- main

def on_signal(_sig, _frame) -> None:
    global stopping
    stopping = True


def main() -> int:
    signal.signal(signal.SIGTERM, on_signal)
    signal.signal(signal.SIGINT, on_signal)
    if not os.path.isfile(os.path.join(REPO_DIR, "deploy", "docker-compose.yml")):
        log(f"{REPO_DIR} is not the repository (set BLACKLIST_REPO_DIR)")
        return 2
    log(f"started; repository {REPO_DIR}, polling every {POLL_SECS:g} s")
    failed_for: str | None = None
    retry_at = 0.0
    while not stopping:
        try:
            desired, actual = read_mode()
            if desired != actual:
                # After a failed switch, wait before trying the same one again.
                if failed_for != desired or time.time() >= retry_at:
                    try:
                        switch(desired)
                        failed_for = None
                    except Exception as e:
                        switch_failed[desired] += 1
                        failed_for, retry_at = desired, time.time() + 120
                        log(f"switch to {desired} failed: {e}")
            elif actual == "training":
                for job_id, stage in running_train_jobs():
                    if job_id not in done_jobs and not stopping:
                        run_trainer(job_id, stage)
                        break
            else:
                done_jobs.clear()
        except subprocess.TimeoutExpired as e:
            log(f"command timed out: {e.cmd}")
        except Exception as e:  # postgres down, compose error: try again next round
            log(f"error: {e}")
        write_metrics()
        time.sleep(POLL_SECS)
    log("stopping; containers are left as they are")
    return 0


if __name__ == "__main__":
    sys.exit(main())
