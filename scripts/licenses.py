"""配布物に入るライブラリのライセンスを、THIRD_PARTY_LICENSES にまとめる。

使い方：python scripts/licenses.py（依存を変えたら実行し直す）
同じ文面は1つにまとめ、使っているライブラリを並べる。
"""

import collections
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
TARGET = "x86_64-pc-windows-msvc"
NAMES = re.compile(r"^(licen[sc]e|copying|copyright|notice|unlicense)", re.IGNORECASE)


def metadata() -> dict:
    command = ["cargo", "metadata", "--format-version", "1", "--locked"]
    command += ["--filter-platform", TARGET]
    done = subprocess.run(command, cwd=ROOT, capture_output=True, check=True)
    return json.loads(done.stdout)


def shipped(data: dict) -> list[dict]:
    """実行ファイルに入るものだけ（テストとビルド用を除く）。"""
    nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
    packages = {package["id"]: package for package in data["packages"]}
    start = next(i for i, p in packages.items() if p["name"] == "rust_crisp_sheet")
    seen, rest = set(), [start]
    while rest:
        at = rest.pop()
        if at in seen:
            continue
        seen.add(at)
        for dep in nodes[at]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                rest.append(dep["pkg"])
    own = set(data["workspace_members"])
    return sorted((packages[i] for i in seen - own), key=lambda p: (p["name"], p["version"]))


def texts(package: dict) -> list[str]:
    folder = pathlib.Path(package["manifest_path"]).parent
    files = sorted(f for f in folder.iterdir() if f.is_file() and NAMES.match(f.name))
    found = (f.read_text("utf-8", errors="replace").replace("\r\n", "\n").strip() for f in files)
    return [text for text in found if text]


def main() -> int:
    groups: dict[str, list[str]] = collections.defaultdict(list)
    lines, missing = [], []
    for package in shipped(metadata()):
        label = f"{package['name']} {package['version']}"
        source = package.get("repository") or ""
        lines.append(f"- {label} : {package['license']} : {source}".rstrip(" :"))
        found = texts(package)
        for text in found:
            groups[text].append(label)
        if not found:
            missing.append(label)
    rule = "=" * 78
    out = ["RustCrispSheet が使うライブラリとライセンス", ""]
    out += ["scripts/licenses.py が作ったファイル。手で直さない。", ""]
    out += lines
    if missing:
        out += ["", "次のライブラリは、配布元にライセンスの全文がない。種類は上の一覧のとおり。"]
        out += [f"- {label}" for label in missing]
    for text, users in sorted(groups.items(), key=lambda item: item[1]):
        out += ["", rule, *users, rule, "", text]
    path = ROOT / "THIRD_PARTY_LICENSES"
    path.write_text("\n".join(out) + "\n", "utf-8", newline="\n")
    print(f"{len(lines)} 個、文面 {len(groups)} 種、全文なし {len(missing)} 個：{missing}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
