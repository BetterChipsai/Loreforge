"""Bearer-token authentication for the whole API (service contract: "Authentication").

Every request except `GET /health` must carry `Authorization: Bearer <RAG_TOKEN>` (or
`MODULE_TOKEN`, as Loreforge's module manager names it); the token is
compared in constant time. This is a pure ASGI middleware: it answers before routing (so an
unknown path without a token is a 401, not a 404) and never touches a request body, which can be
a 1.5 GB upload stream.
"""
from __future__ import annotations

import hmac
import ipaddress
import json

from starlette.datastructures import Headers
from starlette.types import ASGIApp, Receive, Scope, Send

MIN_TOKEN_LEN = 32
OPEN_PATHS = frozenset({("GET", "/health"), ("HEAD", "/health")})

_UNAUTHORIZED = json.dumps({"error": "unauthorized",
                            "message": "A valid bearer token is required."}).encode()


class AuthConfigError(ValueError):
    """The server must not start with this token / host combination."""


def is_loopback(host: str) -> bool:
    host = host.strip().strip("[]")
    if host.lower() == "localhost":
        return True
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return False


def serve_token(token: str | None, host: str, insecure_no_auth: bool = False) -> str | None:
    """The token `rag serve` must enforce, or None for the dev-only unauthenticated mode.

    A token of MIN_TOKEN_LEN+ characters always enables authentication. Without one the server
    refuses to start, unless `insecure_no_auth` is set AND it listens on a loopback address."""
    if token and len(token) >= MIN_TOKEN_LEN:
        return token
    if insecure_no_auth:
        if is_loopback(host):
            return None
        raise AuthConfigError(
            f"--insecure-no-auth is only allowed on a loopback host (127.0.0.1, ::1, "
            f"localhost), not {host!r}. Set RAG_TOKEN to at least {MIN_TOKEN_LEN} characters.")
    if not token:
        raise AuthConfigError(
            f"RAG_TOKEN is not set. Set it to a random secret of at least {MIN_TOKEN_LEN} "
            "characters (e.g. `openssl rand -hex 32`); the gateway sends it as a bearer token.")
    raise AuthConfigError(f"RAG_TOKEN is too short ({len(token)} characters); it needs at "
                          f"least {MIN_TOKEN_LEN}.")


def token_matches(header: str | None, token: str) -> bool:
    """`header` is 'Bearer <token>' (scheme case-insensitive), compared in constant time."""
    if not header:
        return False
    scheme, _, given = header.partition(" ")
    if scheme.lower() != "bearer":
        return False
    return hmac.compare_digest(given.strip().encode("utf-8"), token.encode("utf-8"))


class BearerAuth:
    def __init__(self, app: ASGIApp, token: str):
        if not token:
            raise AuthConfigError("BearerAuth needs a token")
        self.app, self.token = app, token

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        if scope["type"] != "http":                       # lifespan (no websockets exist)
            await self.app(scope, receive, send)
            return
        if (scope["method"].upper(), scope["path"]) in OPEN_PATHS or token_matches(
                Headers(scope=scope).get("authorization"), self.token):
            await self.app(scope, receive, send)
            return
        await send({"type": "http.response.start", "status": 401, "headers": [
            (b"content-type", b"application/json"),
            (b"content-length", str(len(_UNAUTHORIZED)).encode()),
            (b"www-authenticate", b'Bearer realm="rag"')]})
        await send({"type": "http.response.body", "body": _UNAUTHORIZED})
