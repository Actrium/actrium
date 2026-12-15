ARG BASE_IMAGE=debian:bookworm-slim

FROM ${BASE_IMAGE} AS agent
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
 && groupadd --gid 10001 asp && useradd --uid 10001 --gid asp --system asp
COPY --chmod=0755 dist/asp-agent dist/kubectl /usr/local/bin/
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/asp-agent"]

FROM ${BASE_IMAGE} AS workload
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
 && groupadd --gid 10001 asp && useradd --uid 10001 --gid asp --system asp
COPY --chmod=0755 dist/asp-agent dist/actr /usr/local/bin/
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/asp-agent", "workload"]
