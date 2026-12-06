"""Control-flow exceptions of a training run."""


class Skip(Exception):
    """The run ends as `skipped` (not enough data, nothing changed, identical artefact)."""


class RunLost(Exception):
    """The `train_run` row is no longer `running` (the worker closed it): stop, register nothing."""


class Terminated(Exception):
    """SIGTERM / SIGINT (the GPU agent stops the container on a mode change or time limit)."""


class SealedSplit(Exception):
    """A row of the sealed `test` split or the `gate` hold-out reached the trainer. Never continue."""
