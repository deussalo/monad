#!/usr/bin/env python3
"""Turn the palette's old names into theme lookups, in place: `BG`, `pen::BG`, `super::pen::BG`,
`crate::stage::pen::BG` become `pal().bg`, and a file's own aliases (`const CARD: Color32 = crate::stage::pen::PAD;`)
are removed and their uses become the role they stood for. Comments and strings are left alone. Safe to rerun:
code already converted has nothing left to match.

    python3 cogs-rs/tools/theme_convert.py [--check] [FILE...]   (default: every .rs under crates/cogs-app src and examples)

--check: change nothing, list what would change, exit 1 if anything would.
"""
import pathlib, re, sys

ROLES = ["BG", "FG", "BRIGHT", "ACCENT", "DIM", "FAINT", "LINE", "HOT", "SEL", "BAD", "READ", "PAD", "DEEP", "CAPTION", "RAISE",
         "RAISE2", "INK", "ORANGE", "GREEN", "PURPLE", "BLUE", "DEEPBLUE"]
ROOT = pathlib.Path(__file__).resolve().parent.parent
APP = ROOT / "crates" / "cogs-app"
SKIP = {APP / "src" / "stage" / "pen.rs"}
PATH = r"(?:(?:crate::stage::|cogs::stage::|super::super::|super::)?pen::)"
ALIAS = re.compile(r"^[ \t]*(?:pub(?:\([\w:]+\))? )?const (\w+): Color32 = " + PATH + r"?(" + "|".join(ROLES) + r");[^\n]*\n", re.M)


def code_spans(s):
    """(start, end) of the stretches of s that are code: not comments, strings or char literals."""
    spans, i, start, n = [], 0, 0, len(s)
    while i < n:
        c = s[i]
        if s.startswith("//", i):
            spans.append((start, i)); j = s.find("\n", i); i = n if j < 0 else j; start = i
        elif s.startswith("/*", i):
            spans.append((start, i)); d, i = 1, i + 2
            while i < n and d:
                if s.startswith("/*", i): d += 1; i += 2
                elif s.startswith("*/", i): d -= 1; i += 2
                else: i += 1
            start = i
        elif c == "r" and re.match(r'r#*"', s[i:i + 8]) and (i == 0 or not (s[i - 1].isalnum() or s[i - 1] == "_")):
            spans.append((start, i)); m = re.match(r'r(#*)"', s[i:]); end = '"' + m.group(1)
            j = s.find(end, i + len(m.group(0))); i = n if j < 0 else j + len(end); start = i
        elif c == '"':
            spans.append((start, i)); i += 1
            while i < n and s[i] != '"': i += 2 if s[i] == "\\" else 1
            i += 1; start = i
        elif c == "'":
            m = re.match(r"'(?:\\.[^']*|[^\\'])'", s[i:])
            if m: spans.append((start, i)); i += len(m.group(0)); start = i
            else: i += 1
        else:
            i += 1
    spans.append((start, n))
    return spans


def convert(path, text):
    alias = {}
    def drop(m):
        alias[m.group(1)] = m.group(2)
        return ""
    # an alias's doc comment goes with it
    text = re.sub(r"(?:^[ \t]*///[^\n]*\n)*(?=" + ALIAS.pattern[1:] + ")", "", text, flags=re.M)
    text = ALIAS.sub(drop, text)
    names = {r: r for r in ROLES}
    names.update(alias)
    word = re.compile(r"(?<![\w.])(" + PATH + r")?\b(" + "|".join(sorted(names, key=len, reverse=True)) + r")\b(?!\s*(?:::|!|\())")
    out, last = [], 0
    for a, b in code_spans(text):
        out.append(text[last:a])
        seg = text[a:b]
        out.append(word.sub(lambda m: "pal()." + names[m.group(2)].lower() if (m.group(1) or m.group(2) in names) else m.group(0), seg))
        last = b
    out.append(text[last:])
    new = "".join(out)
    if new != text and not in_scope(path, new):
        crate = "cogs" if "examples" in path.parts else "crate"
        m = re.search(r"^use [^\n]*;\n", new, re.M)
        at = m.start() if m else 0
        new = new[:at] + f"use {crate}::stage::pen::pal;\n" + new[at:]
    return new


def in_scope(path, text):
    if re.search(r"^\s*use (?:super::|crate::stage::|cogs::stage::)?pen::(?:\*|pal\b|\{[^}]*\bpal\b)", text, re.M): return True
    # stage's own modules see its `use pen::*` through `use super::*`
    if path.parent.name == "stage" and re.search(r"^\s*use super::\*;", text, re.M): return True
    return False


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    check = "--check" in sys.argv
    files = [pathlib.Path(a).resolve() for a in args] or sorted(list((APP / "src").rglob("*.rs")) + list((APP / "examples").rglob("*.rs")))
    changed = []
    for f in files:
        if f in SKIP: continue
        t = f.read_text()
        n = convert(f, t)
        if n != t:
            changed.append(f)
            if not check: f.write_text(n)
    for f in changed: print(("would change " if check else "changed ") + str(f.relative_to(ROOT)))
    sys.exit(1 if check and changed else 0)


if __name__ == "__main__":
    main()
