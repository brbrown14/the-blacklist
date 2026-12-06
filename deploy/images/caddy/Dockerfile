# bb-caddy: Caddy + the built web app (web/dist: index.html public,
# admin.html console) + the Caddyfiles in deploy/caddy/.
# Build context: the repository root.
#   docker build -f deploy/images/caddy/Dockerfile -t bb-caddy:local .

# TODO(owner): pin both by digest.
ARG NODE_IMAGE=node:22.12.0-bookworm-slim
ARG CADDY_IMAGE=caddy:2.10.0-alpine

FROM ${NODE_IMAGE} AS web
# "true" makes a missing web/package-lock.json an error. It does not exist
# yet: `npm install` in web/ once, then commit the lock file.
ARG REQUIRE_LOCKFILE=false
ENV CI=true \
    npm_config_fund=false \
    npm_config_audit=false \
    npm_config_update_notifier=false
# The context is mounted, not copied, so optional directories (openapi/) do
# not break the build when they are absent. .dockerignore keeps node_modules
# and dist out.
RUN --mount=type=bind,source=.,target=/ctx \
    set -eu; \
    mkdir -p /src; \
    cp -r /ctx/web /src/web; \
    cp -r /ctx/config /src/config; \
    if [ -d /ctx/openapi ]; then cp -r /ctx/openapi /src/openapi; fi
WORKDIR /src/web
# No install scripts (docs/08-ops-legal-trust/security.md, npm policy).
RUN --mount=type=cache,id=bb-npm-cache,target=/root/.npm \
    set -eu; \
    if [ -f package-lock.json ]; then \
      npm ci --ignore-scripts; \
    elif [ "$REQUIRE_LOCKFILE" = "true" ]; then \
      echo "web/package-lock.json is missing: run npm install in web/ and commit it" >&2; exit 1; \
    else \
      echo "WARNING: building without web/package-lock.json" >&2; \
      npm install --ignore-scripts; \
    fi
RUN set -eu; \
    if [ -f ../openapi/public.json ] && [ -f ../openapi/admin.json ]; then npm run gen:api; fi; \
    npm run build; \
    test -f dist/index.html && test -f dist/admin.html

FROM ${CADDY_IMAGE} AS runtime
# The stock binary carries the file capability cap_net_bind_service; with
# `cap_drop: [ALL]` the kernel then refuses to execute it. A plain copy drops
# the capability (the service binds 80/443 through the
# ip_unprivileged_port_start sysctl set in Compose instead).
RUN cp /usr/bin/caddy /usr/bin/caddy.plain \
 && mv -f /usr/bin/caddy.plain /usr/bin/caddy \
 && adduser -D -H -u 10001 bb \
 && mkdir -p /data /config /srv/web \
 && chown -R 10001:10001 /data /config
COPY deploy/caddy/ /etc/caddy/
COPY --from=web /src/web/dist/ /srv/web/
USER 10001:10001
EXPOSE 80 443 443/udp
CMD ["caddy", "run", "--config", "/etc/caddy/Caddyfile.personal", "--adapter", "caddyfile"]
