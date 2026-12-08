"""Keep source links useful on GitHub and on the published manual."""

import os
import re
from pathlib import Path
from urllib.parse import quote, unquote, urlsplit


ROOT = Path(__file__).resolve().parents[1]
LINK = re.compile(r"(\[[^\]\n]+\])\(([^\s)]+)\)")
FENCE = re.compile(r"^\s*(`{3,}|~{3,})")
REPOSITORY = re.compile(r"[A-Za-z0-9-]+/[A-Za-z0-9_.-]+")
REVISION = re.compile(r"[0-9a-f]{40}")


def on_page_markdown(markdown, *, page, config, files):
    docs = Path(config.docs_dir).resolve()
    source = Path(page.file.abs_src_path).parent
    repository = os.environ.get("GITHUB_REPOSITORY", "")
    github = f"https://github.com/{repository}" if REPOSITORY.fullmatch(repository) else None
    revision = os.environ.get("GITHUB_SHA", "")
    ref = revision if REVISION.fullmatch(revision) else "HEAD"

    def rewrite(match):
        parsed = urlsplit(match[2])
        if parsed.scheme or parsed.netloc or not parsed.path or parsed.path.startswith("/"):
            return match[0]
        path = (source / unquote(parsed.path)).resolve()
        if not path.is_relative_to(ROOT) or not path.exists():
            return match[0]
        if path.is_relative_to(docs):
            file = files.get_file_from_path(path.relative_to(docs).as_posix())
            if file is not None and file.inclusion.is_included():
                return match[0]
        relative = path.relative_to(ROOT).as_posix()
        if github is None:
            return f"{match[1][1:-1]} (`{relative}`)"
        kind = "tree" if path.is_dir() else "blob"
        suffix = f"#{parsed.fragment}" if parsed.fragment else ""
        return f"{match[1]}({github}/{kind}/{ref}/{quote(relative)}{suffix})"

    lines = []
    fence = None
    for line in markdown.splitlines(keepends=True):
        marker = FENCE.match(line)
        if marker:
            token = marker[1]
            if fence is None:
                fence = token
            elif token[0] == fence[0] and len(token) >= len(fence):
                fence = None
            lines.append(line)
        else:
            lines.append(LINK.sub(rewrite, line) if fence is None else line)
    return "".join(lines)
