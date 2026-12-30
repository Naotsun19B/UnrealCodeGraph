"""Build a Windows ZIP from locked sources and a trusted LLVM installation."""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import zipfile

TARGET = "x86_64-pc-windows-msvc"
ROOT = Path(__file__).resolve().parents[1]
NOTICES = ROOT / "packaging/notices"
GUIDES = ("README.md", "README_JP.md", "REFERENCE.md", "REFERENCE_JP.md", "BENCHMARK.md", "BENCHMARK_JP.md")
EXAMPLES = (
    "examples/Movement.cpp",
    "examples/startup-en.png",
    "examples/startup-ja.png",
    "examples/explorer-en.png",
    "examples/explorer-ja.png",
    "examples/explorer-en-light.png",
    "examples/explorer-ja-light.png",
    "examples/activity-en.png",
    "examples/activity-ja.png",
)
PREFIXES = ("LICENSE", "LICENCE", "COPYING", "UNLICENSE", "NOTICE", "COPYRIGHT")


def build() -> tuple[dict, Path]:
    """Keep developer paths out of Rust diagnostics embedded in release binaries."""
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET
    ]))
    target = Path(metadata["target_directory"])
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).resolve()
    flags = ["-C", "target-feature=+crt-static"]
    for path, name in [(cargo_home, "cargo"), (ROOT, "ucg"), (target, "target")]:
        flags.extend(f"--remap-path-prefix={prefix}={name}" for prefix in (str(path), path.as_posix()))
    # MSVC's C assert macro embeds the absolute UTF-16 path of the crate source.
    environment = dict(os.environ, CARGO_ENCODED_RUSTFLAGS="\x1f".join(flags))
    environment["CFLAGS"] = environment.get("CFLAGS", "") + " /DNDEBUG"
    subprocess.run(["cargo", "build", "--locked", "--release", "--target", TARGET],
                   env=environment, check=True)
    return metadata, target / TARGET / "release/ucg.exe"


def add_licenses(archive: zipfile.ZipFile, packages: list[dict]) -> None:
    """Require actual notices for each dependency, including the separate parser licenses."""
    inventory = []
    for package in packages:
        if package["name"] == "ucg":
            continue
        identifier = f"{package['name']}-{package['version']}"
        directory = Path(package["manifest_path"]).parent
        files = sorted(path for path in directory.iterdir()
                       if path.is_file() and path.name.upper().startswith(PREFIXES))
        if identifier in ("webview2-com-0.39.1", "webview2-com-sys-0.39.1", "webview2-com-macros-0.8.1"):
            # All three crates share the same upstream MIT license.
            entry = {key: package[key] for key in ("name", "version", "license", "repository")}
            entry["notices"] = ["webview2-rs.txt"]
            if package["name"] == "webview2-com-sys":
                entry["notices"].append("webview2-loader.txt")
            inventory.append(entry)
            continue
        if not files:
            files = [NOTICES / f"{identifier}.txt"]
        entry = {key: package[key] for key in ("name", "version", "license", "repository")}
        entry["notices"] = []
        for path in files:
            if not path.stat().st_size or path.is_symlink():
                raise ValueError(f"Invalid notice for {identifier}")
            name = path.name if path.parent == NOTICES else f"{identifier}/{path.name}"
            archive.write(path, "licenses/" + name)
            entry["notices"].append(name)
        inventory.append(entry)
    for component in ("llvm", "clang", "llvm-components", "webview2-rs", "webview2-loader"):
        archive.write(NOTICES / f"{component}.txt", f"licenses/{component}.txt")
    archive.writestr("licenses/dependencies.json", json.dumps(inventory, indent=2) + "\n")


def verify(path: Path, version: str) -> None:
    """Smoke-test the extracted binary and resource headers with a restricted PATH."""
    with zipfile.ZipFile(path) as archive, tempfile.TemporaryDirectory(dir=path.parent) as temp:
        if archive.testzip() or len(set(archive.namelist())) != len(archive.namelist()):
            raise ValueError("Corrupt or duplicate ZIP entry")
        # Validate references against the archive itself, including case on other platforms.
        for guide in GUIDES:
            content = archive.read(guide).decode("utf-8")
            for link in re.findall(r"\]\(([^)]+)\)", content):
                target = link.partition("#")[0]
                if target and not target.startswith("https://") and target not in archive.namelist():
                    raise ValueError(f"Missing link in {guide}: {target}")
        for guide in ("README", "REFERENCE", "BENCHMARK"):
            english, japanese = (
                re.findall(rb"```.*?```", archive.read(guide + suffix), re.S)
                for suffix in (".md", "_JP.md")
            )
            if english != japanese:
                raise ValueError(f"Examples differ between translations of {guide}")
        root = Path(temp)
        archive.extractall(root)
        binary = root / "bin/ucg.exe"
        for executable in (binary, binary.with_name("ucg-desktop.exe")):
            data = executable.read_bytes().lower()
            for directory in (Path.home(), ROOT, Path(os.environ["LLVM_ROOT"]).resolve()):
                for prefix in (str(directory), directory.as_posix()):
                    if any(prefix.lower().encode(encoding) in data for encoding in ("utf8", "utf-16le")):
                        raise ValueError(f"Local path in {executable.name}")
        environment = {"SystemRoot": os.environ["SystemRoot"],
                       "PATH": str(Path(os.environ["SystemRoot"]) / "System32"),
                       "TEMP": temp, "TMP": temp}

        def run(*arguments: str) -> bytes:
            """Invoke only the newly extracted executable."""
            return subprocess.check_output([binary, *arguments], cwd=root, env=environment)

        if run("--version").decode().strip() != f"ucg {version}":
            raise ValueError("Version mismatch")
        run("index", "GameEditor", str(root / "examples/Movement.cpp"))
        matches = json.loads(run("query", "GameEditor", "SimulateMovement"))["matches"]
        if not any(item["kind"] == "function" and item["line"] == 10 for item in matches):
            raise ValueError("Getting started example does not match the guides")
        source = root / "sample.cpp"
        source.write_text("#include <stddef.h>\nsize_t Answer(){return 42;}\n", encoding="utf8")
        run("index", "demo", str(source))
        if not json.loads(run("query", "demo", "Answer"))["matches"]:
            raise ValueError("No syntax evidence")
        report = json.loads(run("analyze", "demo", str(source), "--", "-nostdlibinc"))
        if report["status"] != "complete":
            raise ValueError("Clang resource check failed")


def main(destination: Path) -> None:
    """Publish local artifacts only after extraction and verification succeed."""
    os.chdir(ROOT)
    metadata, binary = build()
    version = next(item["version"] for item in metadata["packages"] if item["name"] == "ucg")
    headers = Path(os.environ["LLVM_ROOT"]) / "lib/clang/20/include"
    if not (headers / "stddef.h").is_file():
        raise FileNotFoundError(headers)
    destination.mkdir(parents=True, exist_ok=True)
    output = destination / f"UnrealCodeGraph-{version}-windows-x64.zip"
    checksum = output.with_suffix(".zip.sha256")
    if output.exists() or checksum.exists():
        raise FileExistsError(output)
    with tempfile.TemporaryDirectory(dir=destination) as work:
        path = Path(work) / output.name
        # Cargo normalizes timestamps. Some archives predate the ZIP epoch.
        with zipfile.ZipFile(path, "x", compression=zipfile.ZIP_DEFLATED, strict_timestamps=False) as archive:
            for name in ("LICENSE", "THIRD_PARTY_NOTICES.txt", *GUIDES, *EXAMPLES):
                archive.write(ROOT / name, name)
            archive.write(binary, "bin/ucg.exe")
            archive.write(binary.with_name("ucg-desktop.exe"), "bin/ucg-desktop.exe")
            for header in sorted(headers.rglob("*")):
                if header.is_file():
                    if header.is_symlink() or header.suffix not in ("", ".h", ".modulemap", ".tcc", ".inc"):
                        raise ValueError(header)
                    archive.write(header, "lib/clang/20/include/" + header.relative_to(headers).as_posix())
            add_licenses(archive, metadata["packages"])
        verify(path, version)
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        path.rename(output)
        with checksum.open("x", encoding="utf8", newline="\n") as stream:
            stream.write(f"{digest}  {output.name}\n")
        print(output, digest)


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
