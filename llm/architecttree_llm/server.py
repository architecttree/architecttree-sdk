"""An ArchitectTree server: its MCP (POST /api/v1/mcp/) and the REST
import and export of a project's model, with a personal access token."""

from __future__ import annotations

import json
import urllib.error
import urllib.request
from typing import Protocol

PROTOCOL_VERSION = "2025-06-18"


class ServerError(Exception):
    pass


class Server(Protocol):
    """What the runner needs of a server (a fake one in the tests)."""

    def tools(self) -> list[dict]: ...

    def prompt(self, name: str) -> str | None: ...

    def call(self, name: str, arguments: dict) -> tuple[str, bool]: ...

    def create_project(self, slug: str) -> str: ...

    def import_document(self, project: str, document: dict) -> None: ...


class HttpServer:
    def __init__(self, url: str, token: str | None, timeout: float = 300):
        self.url = url.rstrip("/")
        self.token = token or None
        self.timeout = timeout

    def _request(self, method: str, path: str, body: bytes | None, content_type: str | None) -> tuple[int, bytes]:
        request = urllib.request.Request(self.url + path, data=body, method=method)
        if content_type:
            request.add_header("Content-Type", content_type)
        request.add_header("Accept", "application/json, text/event-stream")
        if self.token:
            request.add_header("Authorization", f"Bearer {self.token}")
        try:
            with urllib.request.urlopen(request, timeout=self.timeout) as response:
                return response.status, response.read()
        except urllib.error.HTTPError as e:
            return e.code, e.read()
        except urllib.error.URLError as e:
            raise ServerError(f"{self.url}{path}: {e.reason}") from e

    def rpc(self, method: str, params: dict) -> dict:
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
        status, text = self._request("POST", "/api/v1/mcp/", body, "application/json")
        if status == 401:
            raise ServerError(
                f"{self.url}: HTTP 401: set ARCHITECTTREE_TOKEN to a personal access token of this server"
            )
        try:
            answer = json.loads(text)
        except json.JSONDecodeError as e:
            raise ServerError(f"{self.url}: HTTP {status}: {text[:300]!r}") from e
        return answer

    def tools(self) -> list[dict]:
        answer = self.rpc("tools/list", {})
        if "error" in answer:
            raise ServerError(f"tools/list: {answer['error']}")
        return answer["result"].get("tools", [])

    def prompt(self, name: str) -> str | None:
        answer = self.rpc("prompts/get", {"name": name})
        if "error" in answer:
            return None
        texts = [m.get("content", {}).get("text", "") for m in answer["result"].get("messages", [])]
        text = "\n\n".join(t for t in texts if t)
        return text or None

    def call(self, name: str, arguments: dict) -> tuple[str, bool]:
        answer = self.rpc("tools/call", {"name": name, "arguments": arguments})
        if "error" in answer:
            e = answer["error"]
            return f"Error {e.get('code')}: {e.get('message')}", True
        result = answer["result"]
        text = "\n".join(c.get("text", "") for c in result.get("content", []) if "text" in c)
        return text, bool(result.get("isError"))

    def create_project(self, slug: str) -> str:
        text, error = self.call("create_project", {"slug": slug})
        if error:
            raise ServerError(f"create_project {slug}: {text}")
        try:
            data = json.loads(text)
            return data.get("project") or f"{data['owner']}/{data['slug']}"
        except (json.JSONDecodeError, KeyError):
            # Older servers answer in words: find owner/slug in them.
            for word in text.replace('"', " ").split():
                if word.endswith("/" + slug):
                    return word
            raise ServerError(f"create_project {slug}: {text}")

    def import_document(self, project: str, document: dict) -> None:
        owner, slug = project.split("/", 1)
        status, text = self._request(
            "POST",
            f"/api/v1/projects/{owner}/{slug}/import/?format=json",
            json.dumps(document).encode(),
            "application/json",
        )
        if status >= 300:
            raise ServerError(f"import into {project}: HTTP {status}: {text[:300]!r}")

    def export_document(self, project: str) -> dict:
        owner, slug = project.split("/", 1)
        status, text = self._request("GET", f"/api/v1/projects/{owner}/{slug}/export/?format=json", None, None)
        if status != 200:
            raise ServerError(f"export of {project}: HTTP {status}: {text[:300]!r}")
        return json.loads(text)
