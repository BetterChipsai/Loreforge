"""Error bodies, as the service contract specifies: `{"error": "<code>", "message": "<sentence>"}`.

Every failure leaves the service in this shape, with a status and code from the contract's
table: our own `ApiError`s, FastAPI's request validation (422 by default, here 400 `invalid`),
the framework's own refusals (`_http`, below) and unexpected exceptions (500 `internal`, logged,
never echoed).

The framework raises an HTTP error of its own in three places this app can reach: a JSON body
it cannot decode (400: bytes that are not UTF-8, nesting deeper than the parser goes, a client
that broke off), an unknown path (404) and a wrong method on a known path (405, with `Allow`).
Its other ones (form parsing, static files, security schemes, a request size limit) belong to
features this app does not use. Should one arrive all the same, it is logged and answered as
the nearest row of the table, never with the framework's status, code or text.
"""
from __future__ import annotations

from fastapi import FastAPI, Request
from fastapi.exceptions import RequestValidationError
from fastapi.responses import JSONResponse
from starlette.exceptions import HTTPException as StarletteHTTPException

from src.logging_setup import get_logger

log = get_logger(__name__)

INTERNAL = "The service failed to handle the request."     # the one sentence of every 500


class ApiError(Exception):
    """An error the client is told about: HTTP status, contract error code, English message."""

    def __init__(self, status: int, code: str, message: str):
        super().__init__(message)
        self.status, self.code, self.message = status, code, message


def invalid(message: str) -> ApiError:
    return ApiError(400, "invalid", message)


def not_found(message: str) -> ApiError:
    return ApiError(404, "not_found", message)


def error_response(status: int, code: str, message: str,
                   headers: dict[str, str] | None = None) -> JSONResponse:
    return JSONResponse({"error": code, "message": message}, status_code=status, headers=headers)


def _validation_message(exc: RequestValidationError) -> str:
    """The first problem, by parameter name — never the rejected value itself."""
    errors = exc.errors()
    if not errors:
        return "The request is malformed."
    first = errors[0]
    loc = [str(p) for p in first.get("loc", ()) if p not in ("body", "query", "path", "header")]
    what = ".".join(loc) or "request body"
    if first.get("type") == "json_invalid":
        return "The request body is not valid JSON."
    msg = str(first.get("msg", "is invalid")).rstrip(".")
    return f"Invalid {what}: {msg[0].lower() + msg[1:] if msg else 'invalid'}."


def sorted_allow(value: str) -> str:
    """An `Allow` header's methods in alphabetical order. The framework joins a route's
    methods from a set, so its own order differs from one process to the next."""
    return ", ".join(sorted(m.strip() for m in value.split(",") if m.strip()))


def install(app: FastAPI) -> None:
    @app.exception_handler(ApiError)
    async def _api_error(_request: Request, exc: ApiError) -> JSONResponse:
        return error_response(exc.status, exc.code, exc.message)

    @app.exception_handler(RequestValidationError)
    async def _validation(_request: Request, exc: RequestValidationError) -> JSONResponse:
        return error_response(400, "invalid", _validation_message(exc))

    @app.exception_handler(StarletteHTTPException)
    async def _http(request: Request, exc: StarletteHTTPException) -> JSONResponse:
        if exc.status_code == 400:
            return error_response(400, "invalid", "The request body could not be read.")
        if exc.status_code == 404:
            return error_response(404, "not_found", "No such path.")
        if exc.status_code == 405:
            headers = {name: sorted_allow(value) if name.lower() == "allow" else value
                       for name, value in (exc.headers or {}).items()}
            return error_response(405, "method_not_allowed",
                                  "This method is not allowed on this path.", headers or None)
        # nothing in this app raises these: the detail is the framework's text, so it is logged
        # and the client gets a row of the contract's table instead
        log.warning("unexpected HTTP error %s on %s %s: %s", exc.status_code, request.method,
                    request.url.path, exc.detail)
        if 400 <= exc.status_code < 500:
            return error_response(400, "invalid", "The request is malformed.")
        return error_response(500, "internal", INTERNAL)

    @app.exception_handler(Exception)
    async def _unexpected(request: Request, exc: Exception) -> JSONResponse:
        log.exception("unhandled error on %s %s", request.method, request.url.path,
                      exc_info=exc)
        return error_response(500, "internal", INTERNAL)
