"""Export shipped Lua defaults and built-in tool contracts for the manual."""

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs"


def run(binary, *args):
    result = subprocess.run(
        [binary, *args],
        cwd=ROOT,
        env={**os.environ, "NO_COLOR": "1", "TERM": "dumb", "COLUMNS": "100"},
        capture_output=True,
        check=False,
        text=True,
        timeout=20,
    )
    if result.returncode:
        raise RuntimeError(f"alsvth {' '.join(map(str, args))} failed\n{result.stderr.strip()}")
    return result.stdout


def tool_page(binary):
    with TemporaryDirectory(prefix="alsvith-reference-") as folder:
        temporary = Path(folder)
        config = temporary / "config.lua"
        workspace = temporary / "workspace"
        workspace.mkdir()
        config.write_text(
            'return {providers={fixture={kind="openai_compatible",base_url="http://127.0.0.1:9/v1",'
            'model="reference",tool_mode="compatible",context_window=16384}},'
            'agents={general={delegation={profiles={"research"},max_children=1}}},'
            'profiles={general={agent="general",provider="fixture"}}}\n',
            encoding="utf-8",
        )
        tools = json.loads(run(
            binary, "--config", config, "--data-dir", temporary / "data",
            "--workspace", workspace, "tools", "list", "--all", "--json",
        ))
    if not tools:
        raise RuntimeError("the executable returned an empty built-in tool catalog")
    blocks = [
        "# Built-in tool contracts",
        "This catalog is generated with a workspace, a compatible tool provider, and delegation "
        "to the `research` profile. The delegation schema lists profiles enabled by the active "
        "agent. Use `alsvth tools list --all` to inspect the catalog and blockers for your current scope.",
    ]
    for tool in sorted(tools, key=lambda item: item["name"]):
        schema = json.dumps(tool["schema"], ensure_ascii=False, indent=2, sort_keys=True)
        blocks.append(
            f"## `{tool['name']}`\n\n{tool['description']}\n\n"
            f"Effect `{tool['effect']}`.\n\n```json\n{schema}\n```"
        )
    return "\n\n".join(blocks) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--check", action="store_true", help="check existing pages without writing")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    defaults = run(binary, "config", "defaults").rstrip()
    pages = {
        DOCS / "guides" / "tool-contracts.md": tool_page(binary),
        DOCS / "configuration" / "defaults.md": (
            "# Shipped Lua defaults\n\n"
            "Run `alsvth config defaults` to print this Lua from your installed executable. "
            "Use the [configuration guide](../configuration.md) for precedence and examples.\n\n"
            f"```lua\n{defaults}\n```\n"
        ),
    }
    outdated = []
    for path, content in pages.items():
        if args.check:
            if not path.is_file() or path.read_text(encoding="utf-8") != content:
                outdated.append(path.relative_to(ROOT))
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")
    if outdated:
        parser.exit(1, "Regenerate these pages:\n" + "\n".join(map(str, outdated)) + "\n")
    print(f"{'Checked' if args.check else 'Generated'} {len(pages)} reference pages.")


if __name__ == "__main__":
    try:
        main()
    except RuntimeError as error:
        sys.exit(str(error))
