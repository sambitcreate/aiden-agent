FROM mirror.gcr.io/library/node:22.23.4-bookworm@sha256:7702d8aa4d5910871692af4480eb3ba86f23047a6417a44d857d06c95d060d3f AS build
ENV ELECTRON_SKIP_BINARY_DOWNLOAD=1 PI_TELEMETRY=0 PI_OFFLINE=1
WORKDIR /build
# iproute2 (`ss`) verifies inherited Linux AF_UNIX stdio socketpairs for MCP orphan cleanup.
RUN --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt,sharing=locked \
    rm -f /etc/apt/apt.conf.d/docker-clean && \
    apt-get update -qq && \
    apt-get install -y --no-install-recommends libssl-dev ca-certificates openssl iproute2
COPY package.json package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci --ignore-scripts
COPY packages/cli/package.json packages/cli/package-lock.json ./packages/cli/
RUN --mount=type=cache,target=/root/.npm npm ci --prefix packages/cli
COPY main ./main
COPY renderer ./renderer
COPY resources ./resources
COPY native ./native
COPY scripts ./scripts
COPY packages/cli ./packages/cli
COPY eslint.config.js THIRD_PARTY_NOTICES.md ./
RUN npm run lint --prefix packages/cli && npm run build --prefix packages/cli && npm run type-check --prefix packages/cli

RUN node scripts/workflow-script-worker-smoke.mjs packages/cli/dist/app/workflow-script-host.cjs

RUN node scripts/build-subagent-file-mutator.mjs --test && node --test scripts/subagent-file-mutator.test.mjs && node scripts/build-subagent-shell-runner.mjs --test && node_modules/.bin/tsx --test main/services/subagents/subagent-shell-runner-io.test.ts

RUN npm test --prefix packages/cli

# Runtime dependencies only: the packages the bundle loads from node_modules
# at run time (photon, quickjs-wasi's wasm file, minimatch for the glob
# worker, the optional sherpa-onnx speech engine). Everything else, the pi
# packages included, is bundled and lives in devDependencies. No esbuild,
# TypeScript, sources, or tests reach the final image.
FROM mirror.gcr.io/library/node:22.23.4-bookworm@sha256:7702d8aa4d5910871692af4480eb3ba86f23047a6417a44d857d06c95d060d3f AS runtime-deps
WORKDIR /deps
COPY packages/cli/package.json packages/cli/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci --omit=dev

FROM mirror.gcr.io/library/node:22.23.4-bookworm-slim@sha256:5ec23b7c622b00547753bc6ffd78085dd868a68aeb41c8e0a1418f033e13d96d
# iproute2 (`ss`) verifies inherited Linux AF_UNIX stdio socketpairs for MCP orphan cleanup.
RUN --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt,sharing=locked \
    rm -f /etc/apt/apt.conf.d/docker-clean && \
    apt-get update -qq && \
    apt-get install -y --no-install-recommends git openssl ca-certificates libssl3 avahi-utils bzip2 iproute2
COPY --from=runtime-deps --chown=node:node /deps/node_modules /opt/aiden/node_modules
COPY --from=build --chown=node:node /build/packages/cli/package.json /opt/aiden/package.json
COPY --from=build --chown=node:node /build/packages/cli/dist/app /opt/aiden/dist/app
ENV AIDEN_CODING_AGENT_DIR=/home/node/.aiden/agent PI_TELEMETRY=0
USER node
WORKDIR /workspace
EXPOSE 49320
ENTRYPOINT ["node", "/opt/aiden/dist/app/cli.js"]
CMD ["serve"]
