"""Upload of one artefact directory to the `models` bucket (Garage, S3 API).

boto3. UNVERIFIED (from memory, not run): the `Config` options below, in
particular `request_checksum_calculation` / `response_checksum_validation`
(newer botocore sends CRC checksums by default, which some S3-compatible
stores reject; whether Garage needs this switch is not checked).
"""

from __future__ import annotations

import logging
from pathlib import Path

from .config import Settings

log = logging.getLogger(__name__)


class ModelStore:
    def __init__(self, settings: Settings):
        import boto3
        from botocore.config import Config

        options = {
            "signature_version": "s3v4",
            "s3": {"addressing_style": "path" if settings.s3_path_style else "auto"},
            "retries": {"max_attempts": 5, "mode": "standard"},
        }
        try:
            config = Config(
                **options,
                request_checksum_calculation="when_required",
                response_checksum_validation="when_required",
            )
        except TypeError:  # older botocore without these options
            config = Config(**options)
        self.bucket = settings.models_bucket
        self.client = boto3.client(
            "s3",
            endpoint_url=settings.s3_endpoint,
            region_name=settings.s3_region,
            aws_access_key_id=settings.s3_access_key,
            aws_secret_access_key=settings.s3_secret_key,
            config=config,
        )

    def list_sizes(self, prefix: str) -> dict[str, int]:
        """`{key relative to prefix: size}` of every object under the prefix."""
        out: dict[str, int] = {}
        token = None
        while True:
            kwargs = {"Bucket": self.bucket, "Prefix": prefix}
            if token:
                kwargs["ContinuationToken"] = token
            page = self.client.list_objects_v2(**kwargs)
            for obj in page.get("Contents", []):
                out[obj["Key"][len(prefix) :]] = int(obj["Size"])
            if not page.get("IsTruncated"):
                return out
            token = page.get("NextContinuationToken")

    def upload_dir(self, directory: Path, prefix: str) -> list[str]:
        """Uploads every file under `directory` to `<prefix><relative path>`; returns the keys.

        An existing prefix is never overwritten. If it already holds exactly
        these files with these sizes (an earlier run uploaded the same artefact
        and died before registering it), nothing is uploaded and the call
        succeeds; any other content under the prefix is an error.
        """
        if not prefix.endswith("/"):
            prefix += "/"
        files = sorted(p for p in directory.rglob("*") if p.is_file())
        local = {p.relative_to(directory).as_posix(): p.stat().st_size for p in files}
        remote = self.list_sizes(prefix)
        if remote:
            if remote == local:
                log.info("s3://%s/%s already holds this artefact; not uploading again", self.bucket, prefix)
                return []
            raise RuntimeError(
                f"s3://{self.bucket}/{prefix} already exists with other content; not overwriting"
            )
        keys = []
        for path in files:
            key = prefix + path.relative_to(directory).as_posix()
            log.info("upload %s (%d bytes)", key, path.stat().st_size)
            self.client.upload_file(str(path), self.bucket, key)
            keys.append(key)
        return keys

    def delete_keys(self, keys: list[str]) -> None:
        """Best-effort removal of objects this run uploaded (after a lost run)."""
        for key in keys:
            try:
                self.client.delete_object(Bucket=self.bucket, Key=key)
            except Exception as e:  # noqa: BLE001
                log.warning("could not delete %s: %s", key, e)
