# 08 — Operations, legal and trust (P8)

Everything that keeps the system safe to run and defensible to publish: security, observability, backups, legal and privacy preparation, public policies, and the runbooks.

## Responsibilities

- Threat model and the controls that answer it; host and container hardening; secrets practice.
- Metrics catalogue, dashboards, alert rules, log policy.
- Backup, restore and disaster recovery, with stated RPO and RTO.
- A structured brief for legal counsel (defamation, GDPR, source terms). **Nothing in this folder is legal advice.**
- The public-facing policies: methodology, corrections, disputes, takedown, transparency log.
- Operational runbooks.
- CI policy checks (formatting, lint, dependency audit, image scanning).

## Not in this section

- The Compose service definitions themselves (`../01-foundation-data-model/compose-topology.md`). This section states what they must satisfy.
- The fetch layer's implementation (`../02-ingestion-connectors/fetch-layer.md`). This section states the SSRF and politeness requirements it must meet.
- Authentication and permissions for staff (`../05-review-moderation/authn-authz.md`), abuse protection on public endpoints (`../06-public-api-web/abuse-protection.md`). This section sets the requirements and reviews them in the threat model.

## Docs

| Doc | Content |
|---|---|
| [architecture.md](architecture.md) | Operational view: exposure, monitoring and backup flows |
| [security.md](security.md) | Threat model, network exposure, Caddy outline, secrets, supply chain, host hardening, SSRF |
| [observability.md](observability.md) | Metrics catalogue, dashboards, alerts, log policy |
| [backup-dr.md](backup-dr.md) | What is backed up, schedule, RPO/RTO, restore drill |
| [legal-and-privacy.md](legal-and-privacy.md) | Brief for counsel: defamation controls, GDPR, open questions |
| [public-policies.md](public-policies.md) | Methodology page, corrections, dispute SLA, unpublish criteria, transparency log |
| [runbooks.md](runbooks.md) | Step-by-step procedures |
| [tech-stack.md](tech-stack.md) | Tools |
| [decisions.md](decisions.md) | ADRs O-01 … |
| [implementation-plan.md](implementation-plan.md) | Milestones |

## Standing rules

1. **Launch is blocked** until counsel has reviewed [legal-and-privacy.md](legal-and-privacy.md) and open decision OD-5 (publisher identity and jurisdiction) is closed.
2. Any band's public assessment can be withdrawn by one admin action in under a minute ([runbooks.md](runbooks.md), "Emergency unpublish").
3. A backup that has not been restored in a drill is not counted as a backup.
4. No personal data in logs or metrics labels.
5. No new outbound destination without an entry in `../02-ingestion-connectors/sources/` or in [security.md](security.md).
