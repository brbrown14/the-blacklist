# The Blacklist — operator shortcuts. Every target is a thin wrapper around a
# command that is also written out in deploy/README.md.
# Scripts are run with `sh`: they carry no executable bit.

SHELL := /bin/sh
.DEFAULT_GOAL := help

BASE    := -f deploy/docker-compose.yml
DEV     := docker compose $(BASE) -f deploy/docker-compose.dev.yml
# Production / personal: add overrides with COMPOSE_EXTRA, e.g.
#   make up COMPOSE_EXTRA="-f deploy/docker-compose.personal.yml"
PROD    := docker compose --env-file .env $(BASE) $(COMPOSE_EXTRA)

.PHONY: help
help: ## List targets
	@grep -E '^[a-zA-Z0-9_-]+:.*## ' $(MAKEFILE_LIST) | awk -F ':.*## ' '{printf "  %-18s %s\n", $$1, $$2}'

# ------------------------------------------------------------ development
.PHONY: dev dev-build dev-down dev-reset dev-logs dev-psql dev-cli
dev: ## Start the development stack (no GPU, no models, no sops) on http://localhost:8080
	$(DEV) up --build

dev-build: ## Build the development images
	$(DEV) build

dev-down: ## Stop the development stack (keeps its volumes)
	$(DEV) down

dev-reset: ## Stop the development stack and DELETE its volumes
	$(DEV) down -v

dev-logs: ## Follow development logs
	$(DEV) logs -f --tail 100

dev-psql: ## psql into the development database as the superuser
	$(DEV) exec postgres psql -U postgres -d blacklist

dev-cli: ## Run bb-cli in the development stack: make dev-cli ARGS="jobs stats"
	$(DEV) --profile tools run --rm cli $(ARGS)

# ----------------------------------------------------- personal / production
.PHONY: host-prepare secrets build up down ps logs migrate cli backup backup-quick garage-bootstrap config
host-prepare: ## (root) Create the data directories under DATA_ROOT
	sh deploy/host/prepare-host.sh

secrets: ## (root) Decrypt config/secrets.enc.yaml into the tmpfs secrets directory
	sh deploy/secrets/render-secrets.sh

build: ## Build all images (needs LLAMA_CPP_REF in .env)
	$(PROD) --profile tools --profile teacher --profile train build

up: ## Start the stack
	$(PROD) up -d

down: ## Stop the stack (data stays under DATA_ROOT)
	$(PROD) down

ps: ## Show service state
	$(PROD) --profile tools --profile teacher --profile train ps

logs: ## Follow logs: make logs S=worker
	$(PROD) logs -f --tail 100 $(S)

migrate: ## Apply database migrations (also runs on every `up`)
	$(PROD) run --rm migrate

cli: ## Run bb-cli: make cli ARGS="gpu status"
	$(PROD) --profile tools run --rm cli $(ARGS)

backup: ## (root) Run the nightly backup now
	sh deploy/backup/run-backup.sh nightly

backup-quick: ## (root) Database dump only, into backup-staging (before a migration)
	sh deploy/backup/run-backup.sh quick

garage-bootstrap: ## One-time: Garage layout, buckets and access keys
	sh deploy/garage/bootstrap.sh

config: ## Print the resolved Compose configuration
	$(PROD) --profile tools --profile teacher --profile train --profile obs-logs config

# ------------------------------------------------------------------ checks
.PHONY: check-compose check-rust check-web
check-compose: ## Compose policy check (needs jq)
	sh deploy/ci/compose-policy.sh

check-rust: ## fmt, clippy, tests
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo test --workspace --locked

check-web: ## Web lint, types, tests
	cd web && npm run lint && npm run typecheck && npm test
