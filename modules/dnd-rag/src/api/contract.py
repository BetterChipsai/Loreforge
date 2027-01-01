"""The version of the service contract, on every answer (`contract/README.md`, "Versions").

Loreforge and this service are updated one after the other, so for a while each may speak another
version. Loreforge reads this header and pauses Sourcebooks until the other one is updated too.
"""
from __future__ import annotations

from starlette.types import ASGIApp, Message, Receive, Scope, Send

# "Service contract v2" in contract/README.md; `rag::CONTRACT_VERSION` in Loreforge.
CONTRACT_VERSION = 2
HEADER = "X-Sourcebooks-Contract"


class ContractHeader:
    def __init__(self, app: ASGIApp):
        self.app = app

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        async def send_with_header(message: Message) -> None:
            if message["type"] == "http.response.start":
                header = (HEADER.lower().encode(), str(CONTRACT_VERSION).encode())
                message = {**message, "headers": [*message.get("headers", []), header]}
            await send(message)

        await self.app(scope, receive, send_with_header)
