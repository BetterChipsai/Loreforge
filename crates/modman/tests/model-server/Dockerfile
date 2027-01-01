# A stand-in for the official Ollama image in `tests/docker.rs`, which takes gigabytes: it runs as
# root, keeps its models in /root/.ollama, answers on port 11434 and has no health check. It is
# never part of a release.
FROM busybox:1.37@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
ARG VERSION
ENV VERSION=${VERSION}
COPY --chmod=0755 ollama /bin/ollama
ENTRYPOINT ["/bin/ollama"]
CMD ["serve"]
