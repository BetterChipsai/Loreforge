"""Error bodies, as the service contract specifies: `{"error": "<code>", "message": "<sentence>"}`.

Every failure leaves the service in this shape: our own `ApiError`s, FastAPI's request
validation (422 by default, here 400 `invalid`), unknown paths (404 `not_found`), a wrong method
on a known path (405 `method_not_allowed`) and unexpected exceptions (500 `internal`, logged,
never echoed).
"""
from __future__ import annotations

from fastapi import FastAPI, Request
from fastapi.exceptions import RequestValidationError
from fastapi.responses import JSONResponse
from starlette.exceptions import HTTPException as StarletteHTTPException

from src.logging_setup import get_logger

log = get_logger(__name__)


class ApiError(Exception):
    """An error the client is told about: HTTP status, contract error code, English message."""

    def __init__(self, status: int, code: str, message: str,
                 headers: dict[str, str] | None = None):
        super().__init__(message)
        self.status, self.code, self.message, self.headers = status, code, message, headers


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


def install(app: FastAPI) -> None:
    @app.exception_handler(ApiError)
    async def _api_error(_request: Request, exc: ApiError) -> JSONResponse:
        return error_response(exc.status, exc.code, exc.message, exc.headers)

    @app.exception_handler(RequestValidationError)
    async def _validation(_request: Request, exc: RequestValidationError) -> JSONResponse:
        return error_response(400, "invalid", _validation_message(exc))

    @app.exception_handler(StarletteHTTPException)
    async def _http(_request: Request, exc: StarletteHTTPException) -> JSONResponse:
        if exc.status_code == 404:
            return error_response(404, "not_found", "No such path.")
        if exc.status_code == 405:
            return error_response(405, "method_not_allowed",
                                  "This method is not allowed on this path.",
                                  getattr(exc, "headers", None))
        return error_response(exc.status_code, "http_error", str(exc.detail))

    @app.exception_handler(Exception)
    async def _unexpected(request: Request, exc: Exception) -> JSONResponse:
        log.exception("unhandled error on %s %s", request.method, request.url.path,
                      exc_info=exc)
        return error_response(500, "internal", "The service failed to handle the request.")
