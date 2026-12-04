# System context

## C4 level 1 — context

```mermaid
flowchart TB
  visitor["Public visitor<br/>fan, venue, label, promoter"]
  subject["Band or member<br/>subject of a rating"]
  reviewer["Reviewer / admin<br/>staff"]

  subgraph bb["The Blacklist (single host, Docker Compose)"]
    sys["Evidence platform"]
  end

  subgraph structured["Structured music data"]
    mb["MusicBrainz<br/>dumps + API"]
    wd["Wikidata<br/>SPARQL + dumps"]
    dg["Discogs<br/>CC0 dumps + API"]
    lfm["Last.fm API"]
  end

  subgraph text["Text sources"]
    wp["Wikipedia<br/>MediaWiki API, many languages"]
    ma["Metal Archives<br/>slow HTML crawl"]
    bc["Bandcamp<br/>public pages"]
    news["News<br/>GDELT DOC API + RSS"]
    watch["Watchdog research<br/>curated URL list"]
    bsky["Bluesky<br/>AT Protocol"]
    rd["Reddit API<br/>leads only"]
  end

  offbox["Off-box backup target<br/>restic repository"]
  captcha["Captcha provider"]

  visitor -->|"search, read, request analysis, tip"| sys
  subject -->|"dispute"| sys
  reviewer -->|"review, merge, publish"| sys
  sys -->|"polite fetch, robots enforced"| structured
  sys -->|"polite fetch, robots enforced"| text
  sys -->|"nightly encrypted backup"| offbox
  sys -->|"verify token on public POST"| captcha
```

### Actors

| Actor | Needs | Constraints we accept |
|---|---|---|
| Public visitor | Find a band, read the tier and the evidence behind it | No login in v1. All writes are rate-limited and behind a captcha. |
| Subject (band, member) | Contest a rating, supply a disavowal or correction | Dispute path with an SLA. Persons are data subjects under GDPR. |
| Reviewer | Approve or reject claims, resolve merges and disputes, publish | OIDC login, role-based permissions, every action audited. |
| Admin | Operate the system, manage reviewers, lexicon and source reputation | Same as reviewer plus configuration rights. |

### External systems

Every external source is reached through the one fetch layer in `bb-connectors` (see `../02-ingestion-connectors/fetch-layer.md`). No other crate makes outbound HTTP calls to third parties. The run-time chain runs in-process in `worker`; the teacher, embedding and rerank servers and the trainer are local containers. None of them is an external system, and nothing is sent to a hosted model API (OD-9).

## C4 level 2 — containers

```mermaid
flowchart LR
  subgraph edge_net["edge network (public)"]
    caddy["caddy<br/>TLS, static web, reverse proxy"]
  end

  subgraph app_net["app network (internal)"]
    api["api<br/>bb-api, axum"]
    worker["worker<br/>bb-worker, queue consumers,<br/>run-time chain (ort), GPU passthrough"]
    idp["idp<br/>Authelia OIDC"]
  end

  subgraph data_net["data network (internal)"]
    pg[("postgres<br/>PG 16 + pgvector + pg_trgm")]
    obj[("objstore<br/>Garage S3")]
  end

  subgraph model_net["model network (internal, no egress)"]
    teacher["teacher<br/>llama-server CUDA, GPU,<br/>overnight window only"]
    trainer["trainer<br/>Python, PyTorch, GPU<br/>run-to-completion, profile train"]
    embed["embed<br/>llama-server CPU, bge-m3"]
    rerank["rerank<br/>llama-server CPU, bge-reranker-v2-m3"]
  end

  subgraph obs_net["obs network (internal)"]
    prom["prometheus"]
    graf["grafana"]
    loki["loki (optional profile)"]
  end

  internet(("Internet"))
  internet --> caddy
  caddy --> api
  caddy --> idp
  api --> pg
  api --> obj
  worker --> pg
  worker --> obj
  worker -->|"teacher.label only"| teacher
  worker -->|"starts / stops (GPU modes)"| trainer
  trainer --> pg
  trainer --> obj
  worker --> embed
  worker --> rerank
  worker -->|"egress to sources only"| internet
  prom --> api
  prom --> worker
  prom --> teacher
  graf --> prom
```

Points to note:

- Only `caddy` publishes ports to the host (80, 443). Everything else is reachable only on internal Compose networks.
- Only `worker` has outbound internet access for crawling. `api` needs egress only to the captcha verifier. Model containers (`teacher`, `embed`, `rerank`, `trainer`) have none; base weights are fetched by the operator and pinned in `deploy/models.lock`.
- The GPU is passed through to `worker`, `teacher` and `trainer`, but only one of them uses it at a time (GPU modes, `model-serving.md`). `teacher` runs only in the overnight window; `trainer` runs only when a retrain is due.
- `api` does not call any model server in v1. Public search is trigram + alias only (see `../06-public-api-web/search.md`). A later semantic search endpoint would add `api` to the model network; nothing else changes.
- Grafana is reachable only through the admin hostname behind OIDC.

Service definitions, memory limits and volumes are in `../01-foundation-data-model/compose-topology.md`.
