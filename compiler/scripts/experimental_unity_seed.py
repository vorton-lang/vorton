#!/usr/bin/env python3
"""Build an experimental, untrusted unity source from sibling Ring modules."""

from __future__ import annotations

import argparse
import os
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Sequence


IDENTIFIER_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
TOP_LEVEL_USE_RE = re.compile(
    r"^(?P<prefix>(?:pub[ \t]+)?use[ \t]+)"
    r"(?P<root>[A-Za-z_][A-Za-z0-9_]*)"
    r"(?P<rest>(?:::[^\r\n]*|[ \t][^\r\n]*|//[^\r\n]*|))$"
)
RING_KEYWORDS = {
    "fn",
    "let",
    "mut",
    "move",
    "const",
    "struct",
    "enum",
    "match",
    "impl",
    "effect",
    "handle",
    "with",
    "if",
    "else",
    "catch",
    "test",
    "return",
    "for",
    "in",
    "pub",
    "where",
    "true",
    "false",
    "trait",
    "try",
    "while",
    "break",
    "continue",
    "loop",
    "use",
    "as",
    "extern",
    "mod",
    "super",
    "sig",
    "requires",
    "unsafe",
}
COMPILER_MAIN_ENTRY_CONTRACT = (
    "use cli::{cli_main}\n"
    "\n"
    "fn main() {\n"
    "    cli_main()\n"
    "}\n"
)
COMPILER_MAIN_REPLACEMENT = "fn main() { cli::cli_main() }\n"


class UnitySeedError(ValueError):
    """The requested unity source would be ambiguous or destructive."""


@dataclass(frozen=True)
class _Selection:
    source_dir: Path
    entry: Path
    modules: tuple[Path, ...]


@dataclass
class _LexContext:
    kind: str
    depth: int = 0


@dataclass
class _LexState:
    brace_depth: int = 0
    contexts: list[_LexContext] = field(default_factory=list)


def _plain_ring_filename(value: str | os.PathLike[str], label: str) -> str:
    name = os.fspath(value)
    if not name or Path(name).is_absolute() or "/" in name or "\\" in name:
        raise UnitySeedError(f"{label} must be a direct child filename: {name!r}")
    if Path(name).suffix != ".ring":
        raise UnitySeedError(f"{label} must end in .ring: {name!r}")
    return name


def _paths_overlap(left: Path, right: Path) -> bool:
    if os.path.normcase(str(left.resolve())) == os.path.normcase(str(right.resolve())):
        return True
    if left.exists() and right.exists():
        try:
            return os.path.samefile(left, right)
        except OSError:
            return False
    return False


def _validate_module_name(path: Path) -> None:
    stem = path.stem
    if not IDENTIFIER_RE.fullmatch(stem):
        raise UnitySeedError(f"invalid module name from {path.name!r}: {stem!r}")
    if stem in RING_KEYWORDS:
        raise UnitySeedError(f"reserved module name from {path.name!r}: {stem!r}")


def _select_sources(
    source_dir: str | os.PathLike[str],
    entry: str | os.PathLike[str],
    includes: Sequence[str | os.PathLike[str]] | None,
) -> _Selection:
    source = Path(source_dir).resolve()
    if not source.is_dir():
        raise UnitySeedError(f"source directory does not exist: {source}")

    entry_name = _plain_ring_filename(entry, "entry")
    entry_path = source / entry_name
    if not entry_path.is_file():
        raise UnitySeedError(f"entry file does not exist: {entry_path}")

    if includes is None:
        modules = [
            path
            for path in source.iterdir()
            if path.is_file()
            and path.suffix == ".ring"
            and not _paths_overlap(path, entry_path)
        ]
    else:
        modules = []
        seen_paths: list[Path] = []
        for include in includes:
            include_name = _plain_ring_filename(include, "include")
            include_path = source / include_name
            if _paths_overlap(include_path, entry_path):
                raise UnitySeedError(f"entry file cannot be included: {include_name}")
            if not include_path.is_file():
                raise UnitySeedError(f"include file does not exist: {include_path}")
            if any(_paths_overlap(include_path, seen) for seen in seen_paths):
                raise UnitySeedError(f"duplicate include: {include_name}")
            seen_paths.append(include_path)
            modules.append(include_path)

    modules.sort(key=lambda path: path.name)
    seen_module_names: set[str] = set()
    for module in modules:
        _validate_module_name(module)
        if module.stem in seen_module_names:
            raise UnitySeedError(f"duplicate module name: {module.stem!r}")
        seen_module_names.add(module.stem)

    return _Selection(source, entry_path, tuple(modules))


def _read_lf(path: Path) -> str:
    try:
        text = path.read_bytes().decode("utf-8")
    except UnicodeDecodeError as exc:
        raise UnitySeedError(f"source is not valid UTF-8: {path}") from exc
    return text.replace("\r\n", "\n").replace("\r", "\n")


def _scan_line(line: str, state: _LexState) -> None:
    index = 0
    while index < len(line):
        if state.contexts:
            context = state.contexts[-1]
            if context.kind == "string":
                if line.startswith("\\", index):
                    index += 2
                elif line.startswith("${", index):
                    state.contexts.append(_LexContext("interpolation"))
                    index += 2
                elif line.startswith('"', index):
                    state.contexts.pop()
                    index += 1
                else:
                    index += 1
                continue

            if context.kind == "raw":
                if line.startswith('"', index):
                    state.contexts.pop()
                index += 1
                continue

            if context.kind == "raw_hash":
                if line.startswith('"#', index):
                    state.contexts.pop()
                    index += 2
                else:
                    index += 1
                continue

            # Interpolation expressions are code, but their braces must not
            # affect the surrounding source's module/block depth.
            if line.startswith("//", index):
                return
            if line.startswith('r#"', index):
                state.contexts.append(_LexContext("raw_hash"))
                index += 3
            elif line.startswith('r"', index):
                state.contexts.append(_LexContext("raw"))
                index += 2
            elif line.startswith('"', index):
                state.contexts.append(_LexContext("string"))
                index += 1
            elif line.startswith("{", index):
                context.depth += 1
                index += 1
            elif line.startswith("}", index):
                if context.depth == 0:
                    state.contexts.pop()
                else:
                    context.depth -= 1
                index += 1
            else:
                index += 1
            continue

        if line.startswith("//", index):
            return
        if line.startswith('r#"', index):
            state.contexts.append(_LexContext("raw_hash"))
            index += 3
        elif line.startswith('r"', index):
            state.contexts.append(_LexContext("raw"))
            index += 2
        elif line.startswith('"', index):
            state.contexts.append(_LexContext("string"))
            index += 1
        elif line.startswith("{", index):
            state.brace_depth += 1
            index += 1
        elif line.startswith("}", index):
            state.brace_depth -= 1
            index += 1
        else:
            index += 1


def _rewrite_sibling_uses(source: str, sibling_names: set[str]) -> str:
    state = _LexState()
    rewritten: list[str] = []
    parts = source.split("\n")
    for line_number, line in enumerate(parts):
        output_line = line
        if not state.contexts and state.brace_depth == 0:
            match = TOP_LEVEL_USE_RE.fullmatch(line)
            if match is not None:
                root = match.group("root")
                if root in sibling_names and root not in {"super", "std"}:
                    output_line = (
                        f'{match.group("prefix")}super::{root}{match.group("rest")}'
                    )
        rewritten.append(output_line)
        _scan_line(line, state)
        if line_number != len(parts) - 1:
            rewritten.append("\n")
    return "".join(rewritten)


def _render_selection(selection: _Selection, compiler_main: bool = False) -> str:
    entry = _read_lf(selection.entry)
    if compiler_main and entry != COMPILER_MAIN_ENTRY_CONTRACT:
        raise UnitySeedError(
            "compiler-main entry contract mismatch: expected the exact "
            "LF-normalized compiler/main.ring entry"
        )

    sibling_names = {path.stem for path in selection.modules}
    pieces: list[str] = []
    for module in selection.modules:
        body = _rewrite_sibling_uses(_read_lf(module), sibling_names)
        pieces.append(f"pub mod {module.stem} {{\n")
        pieces.append(body)
        if body and not body.endswith("\n"):
            pieces.append("\n")
        pieces.append("}\n\n")
    pieces.append(COMPILER_MAIN_REPLACEMENT if compiler_main else entry)
    return "".join(pieces)


def render_unity_source(
    source_dir: str | os.PathLike[str],
    entry: str | os.PathLike[str] = "main.ring",
    includes: Sequence[str | os.PathLike[str]] | None = None,
    compiler_main: bool = False,
) -> str:
    """Return canonical LF unity source without writing it."""

    return _render_selection(
        _select_sources(source_dir, entry, includes),
        compiler_main=compiler_main,
    )


def write_unity_source(
    source_dir: str | os.PathLike[str],
    entry: str | os.PathLike[str],
    output: str | os.PathLike[str],
    includes: Sequence[str | os.PathLike[str]] | None = None,
    compiler_main: bool = False,
) -> None:
    """Write canonical LF unity source after proving no source is overwritten."""

    selection = _select_sources(source_dir, entry, includes)
    output_path = Path(output).resolve()
    if output_path.suffix != ".ring":
        raise UnitySeedError(f"output must end in .ring: {output_path}")
    for physical_source in selection.source_dir.iterdir():
        if (
            physical_source.is_file()
            and physical_source.suffix == ".ring"
            and _paths_overlap(output_path, physical_source)
        ):
            raise UnitySeedError(
                f"output overlaps source input: {output_path} ({physical_source.name})"
            )
    if output_path.exists() and not output_path.is_file():
        raise UnitySeedError(f"output is not a regular file: {output_path}")

    rendered = _render_selection(selection, compiler_main=compiler_main)
    output_path.parent.mkdir(parents=True, exist_ok=True)
    with output_path.open("w", encoding="utf-8", newline="\n") as stream:
        stream.write(rendered)


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "Mechanically wrap sibling Ring sources as inline public modules; "
            "the result is an experimental bootstrap seed, not a trusted anchor."
        )
    )
    parser.add_argument("source_dir", type=Path)
    parser.add_argument("--entry", default="main.ring", help="entry filename")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument(
        "--compiler-main",
        action="store_true",
        help=(
            "replace only the exact compiler/main.ring entry with a qualified "
            "root main after wrapping modules"
        ),
    )
    parser.add_argument(
        "--include",
        nargs="+",
        metavar="FILE",
        help="explicit sibling filenames (default: every other .ring file)",
    )
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = _parser()
    args = parser.parse_args(argv)
    try:
        write_unity_source(
            args.source_dir,
            args.entry,
            args.output,
            args.include,
            compiler_main=args.compiler_main,
        )
    except UnitySeedError as exc:
        parser.error(str(exc))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
