# A tiny module for `tests/docker.rs`: it does what every listed module must (ADR-163), and nothing
# else. It is never part of a release.
#
# - It runs as user 10001, who owns its data folders, with a read-only system.
# - It answers on port 8000 and has a health check.
# - `fetch` is its download on install.
FROM busybox:1.37@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
ARG VERSION
# `yes` makes a version that stops right after it has started.
ARG BROKEN=no
ENV VERSION=${VERSION} BROKEN=${BROKEN}
COPY --chmod=0755 fetch serve /usr/local/bin/
RUN mkdir -p /data /models && chown 10001:10001 /data /models
HEALTHCHECK --interval=1s --timeout=2s --retries=5 \
    CMD ["wget", "-q", "-O", "/dev/null", "http://127.0.0.1:8000/version"]
CMD ["/usr/local/bin/serve"]
