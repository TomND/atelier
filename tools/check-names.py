#!/usr/bin/env python3
"""Checks that the tracked files name nothing they must not name.

    python3 tools/check-names.py [--words FILE] [ROOT]
    python3 tools/check-names.py --self-test

- The repository's old address (before the rename to Atelier): links to it
  work only as long as nobody takes the name. Lines that hold `rename:keep`
  and lines between `rename:keep-begin` and `rename:keep-end` may name it
  (docs/DEVELOPMENT.md, *Renaming to Atelier*).
- With `--words FILE`: the words of FILE (one on each line, whole words, any
  case), in texts and in file names. The repository is public and the list is
  not: FILE must lie outside the repository. CI runs without it.

Exits 1 when it found something, 2 when it could not look.
"""

import os
import re
import subprocess
import sys
import tempfile

# In two parts, so this file does not name it.
OLD_ADDRESS = "TomND/" + "copilot-canvas"


def find(root, files, words):
    """`path:line: what` for every name in `files` (relative to `root`)."""
    old = re.compile(re.escape(OLD_ADDRESS), re.IGNORECASE)
    private = re.compile(r"(?<!\w)(?:" + "|".join(map(re.escape, words)) + r")(?!\w)", re.IGNORECASE) if words else None
    found = []
    for name in files:
        if private and private.search(name):
            found.append(f"{name}: a word of the list, in the file's name")
        path = os.path.join(root, name)
        if not os.path.isfile(path):
            continue  # a submodule, a link to nowhere, or deleted and not committed
        with open(path, "rb") as file:
            data = file.read()
        if b"\0" in data[:8192]:
            continue
        kept = False
        for number, line in enumerate(data.decode("utf-8", "replace").splitlines(), 1):
            if "rename:keep-begin" in line:
                kept = True
            if not kept and "rename:keep" not in line and old.search(line):
                found.append(f"{name}:{number}: the repository's old address")
            if "rename:keep-end" in line:
                kept = False
            if private and private.search(line):
                found.append(f"{name}:{number}: a word of the list")
    return found


def read_words(path, root):
    if os.path.commonpath([os.path.realpath(path), os.path.realpath(root)]) == os.path.realpath(root):
        raise ValueError("the list of words must lie outside the repository")
    with open(path, encoding="utf-8-sig") as file:
        words = [line.strip() for line in file if line.strip()]
    if not words:
        raise ValueError("the list of words is empty")
    return words


def self_test():
    with tempfile.TemporaryDirectory() as outer:
        root = os.path.join(outer, "tree")
        os.makedirs(root)
        texts = {
            "bad.md": f"one\nhttps://github.com/{OLD_ADDRESS}/issues\n",
            "kept.md": f"{OLD_ADDRESS} <!-- rename:keep -->\n<!-- rename:keep-begin -->\n{OLD_ADDRESS}\n<!-- rename:keep-end -->\nTomND/atelier\n",
            "after.md": f"rename:keep-begin\nrename:keep-end\n{OLD_ADDRESS.lower()}\n",
            "words.md": "A Zebra-like thing\nzebras are fine\n",
            "zebra.txt": "nothing\n",
        }
        for name, text in texts.items():
            with open(os.path.join(root, name), "w", encoding="utf-8") as file:
                file.write(text)
        with open(os.path.join(root, "binary.png"), "wb") as file:
            file.write(b"\0" + OLD_ADDRESS.encode())
        files = sorted(texts) + ["binary.png", "gone.md"]
        address = [line.split(": ")[0] for line in find(root, files, [])]
        assert address == ["after.md:3", "bad.md:2"], address
        words = os.path.join(outer, "words.txt")
        with open(words, "w", encoding="utf-8") as file:
            file.write("zebra\n\n")
        named = [line.split(": ")[0] for line in find(root, files, read_words(words, root))]
        assert named == ["after.md:3", "bad.md:2", "words.md:1", "zebra.txt"], named
        try:
            read_words(os.path.join(root, "zebra.txt"), root)
        except ValueError:
            pass
        else:
            raise AssertionError("a list inside the repository must be refused")
    print("check-names: self-test passed")
    return 0


def main(args):
    if args == ["--self-test"]:
        return self_test()
    words_file = None
    if "--words" in args:
        at = args.index("--words")
        if at + 1 >= len(args):
            print(__doc__)
            return 2
        words_file = args[at + 1]
        del args[at : at + 2]
    if len(args) > 1 or any(a.startswith("-") for a in args):
        print(__doc__)
        return 2
    root = args[0] if args else os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    try:
        words = read_words(words_file, root) if words_file else []
        listed = subprocess.run(["git", "-C", root, "ls-files", "-z"], check=True, capture_output=True).stdout
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"check-names: {error}", file=sys.stderr)
        return 2
    files = [name for name in listed.decode("utf-8", "replace").split("\0") if name]
    found = find(root, files, words)
    for line in found:
        print(line)
    print(f"check-names: {len(found)} found in {len(files)} files")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
