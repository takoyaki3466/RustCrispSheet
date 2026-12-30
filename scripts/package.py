"""配布用の zip を作る。

使い方：python scripts/package.py [--no-build]
dist/ に RustCrispSheet-<版>-windows-x64.zip と、その SHA-256 を書く。初めてのビルドは約10分。
"""

import hashlib
import os
import pathlib
import subprocess
import sys
import tomllib
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
EXE = ROOT / "target" / "release" / "RustCrispSheet.exe"
NOTE = """RustCrispSheet {version}

■ 使い始める
zip をすべて展開してから、RustCrispSheet.exe を起動してください。インストールは要りません。
Windows 11（64 ビット）用です。

■ 「Windows によって PC が保護されました」と出たとき
このアプリには、発行元を示す有料の署名が付いていません。そのため、初めての起動で出ることがあります。
配布元と SHA-256 を確かめてから、「詳細情報」→「実行」を選んでください。

■ 消すとき
展開したフォルダを消してください。設定、控え、エラーの記録は %APPDATA%\\RustCrispSheet にあります。
変更履歴を残したフォルダには、隠しフォルダ .RustCrispSheet があります。

■ 一緒に入っているもの
使い方.md、関数の一覧.md、LICENSE（MIT）、THIRD_PARTY_LICENSES
"""


def build() -> None:
    """手元のフォルダの名前が実行ファイルに残らないように、置き換えて作る。"""
    cargo = pathlib.Path(os.environ.get("CARGO_HOME", pathlib.Path.home() / ".cargo"))
    # 後に書いたものが優先されるので、広いフォルダから並べる。
    places = [(pathlib.Path.home(), "home"), (cargo, "cargo"), (ROOT, "source")]
    flags = [f"--remap-path-prefix={place}={name}" for place, name in places]
    env = {**os.environ, "CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags)}
    command = ["cargo", "build", "--release", "--locked"]
    command += ["-p", "rust_crisp_sheet", "--bin", "RustCrispSheet"]
    subprocess.run(command, cwd=ROOT, env=env, check=True)


def check() -> None:
    data = EXE.read_bytes()
    home = str(pathlib.Path.home())
    for name in (home, home.replace("\\", "/")):
        if name.encode() in data or name.encode("utf-16-le") in data:
            sys.exit("実行ファイルに、手元のフォルダの名前が残っています")


def main() -> None:
    if "--no-build" not in sys.argv:
        build()
    check()
    with open(ROOT / "Cargo.toml", "rb") as file:
        version = tomllib.load(file)["workspace"]["package"]["version"]
    name = f"RustCrispSheet-{version}-windows-x64"
    target = ROOT / "dist" / f"{name}.zip"
    target.parent.mkdir(exist_ok=True)
    files = {
        "RustCrispSheet.exe": EXE,
        "使い方.md": ROOT / "docs" / "USAGE.md",
        "関数の一覧.md": ROOT / "docs" / "FUNCTIONS.md",
        "LICENSE": ROOT / "LICENSE",
        "THIRD_PARTY_LICENSES": ROOT / "THIRD_PARTY_LICENSES",
    }
    with zipfile.ZipFile(target, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as out:
        note = NOTE.format(version=version).replace("\n", "\r\n")
        out.writestr(f"{name}/はじめにお読みください.txt", note.encode("utf-8-sig"))
        for inside, source in files.items():
            out.write(source, f"{name}/{inside}")
    digest = hashlib.sha256(target.read_bytes()).hexdigest()
    text = f"{digest}  {target.name}\n"
    target.with_suffix(".zip.sha256").write_text(text, encoding="ascii", newline="\n")
    print(f"{target}  {target.stat().st_size / 1e6:.1f} MB\n{digest}")


if __name__ == "__main__":
    main()
