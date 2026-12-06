# bb-backup: pg_dump 16 + rclone + restic and the scripts in deploy/backup/.
# Build context: the repository root.
#   docker build -f deploy/images/backup/Dockerfile -t bb-backup:local .
#
# Based on the same image as the `postgres` service so that pg_dump matches
# the server version exactly.

# TODO(owner): pin by digest (keep in step with the postgres service).
ARG BASE_IMAGE=pgvector/pgvector:0.8.0-pg16

FROM ${BASE_IMAGE} AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends restic rclone zstd ca-certificates \
 && rm -rf /var/lib/apt/lists/*
COPY deploy/backup/backup.sh deploy/backup/journal.sh /usr/local/lib/bb-backup/
USER 10001:10001
ENTRYPOINT ["/bin/sh", "/usr/local/lib/bb-backup/backup.sh"]
CMD []
