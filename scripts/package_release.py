"""Package and smoke-test a RepoMind release already built for the current host."""

import json
import pathlib
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
EXTRA_NOTICES = ROOT / "scripts/release-notices"
PLATFORMS = {
    "x86_64-pc-windows-msvc": "windows-x64",
    "aarch64-apple-darwin": "macos-arm64",
    "x86_64-apple-darwin": "macos-x64",
    "x86_64-unknown-linux-musl": "linux-x64",
    "aarch64-unknown-linux-musl": "linux-arm64",
}
SUPPLEMENTAL_NOTICES = {
    ("objc2-core-foundation", "0.3.2"): ["objc2-frameworks-0.3.2.txt"],
    ("objc2-core-services", "0.3.2"): ["objc2-frameworks-0.3.2.txt"],
    ("tiktoken-rs", "0.7.0"): ["tiktoken-rs-0.7.0.txt", "openai-tiktoken.txt"],
    ("tree-sitter", "0.25.10"): ["tree-sitter-0.25.10.txt"],
    ("tree-sitter-typescript", "0.23.2"): ["tree-sitter-typescript-0.23.2.txt"],
}
NOTICE_NAME = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense)([._-]|$)", re.I)


def output(args, **kwargs):
    return subprocess.check_output(args, cwd=ROOT, encoding="utf-8", timeout=60, **kwargs)


def cargo_metadata(target):
    return json.loads(output([
        "cargo", "+stable", "metadata", "--locked", "--offline",
        "--format-version", "1", "--filter-platform", target,
    ]))


def bundle_notices(metadata, directory, linux):
    notices = directory / "third-party"
    notices.mkdir()
    active_ids = {node["id"] for node in metadata["resolve"]["nodes"]}
    crates = [pkg for pkg in metadata["packages"] if pkg["source"] and pkg["id"] in active_ids]
    summary = [
        "Third-party components for this RepoMind build",
        "",
        "License texts and attribution notices are in the corresponding folders.",
        "The list includes crates used during the build as well as at runtime.",
        "Source for MPL-covered crates is included under third-party/source.",
        "SQLite is bundled from libsqlite3-sys. https://www.sqlite.org/copyright.html",
        "",
    ]
    for pkg in sorted(crates, key=lambda entry: (entry["name"], entry["version"])):
        name, version = pkg["name"], pkg["version"]
        crate = pathlib.Path(pkg["manifest_path"]).parent
        crate_notices = notices / f"{name}-{version}"
        files = {path for path in crate.rglob("*") if path.is_file() and NOTICE_NAME.match(path.name)}
        if pkg["license_file"]:
            files.add(crate / pkg["license_file"])
        extras = SUPPLEMENTAL_NOTICES.get((name, version), [])
        if not extras and not any(path.parent == crate for path in files):
            raise RuntimeError(f"Missing upstream license text for {name} {version}")
        for path in sorted(files):
            target = crate_notices / path.relative_to(crate)
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, target)
        for filename in extras:
            crate_notices.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(EXTRA_NOTICES / filename, crate_notices / filename)
        if "MPL-2.0" in (pkg["license"] or ""):
            shutil.copytree(crate, notices / "source" / f"{name}-{version}",
                            ignore=shutil.ignore_patterns(".cargo-ok"))
        summary.append(f'{name} {version}: {pkg["license"] or "see included license"}')
        summary.append(f"  Source: https://crates.io/api/v1/crates/{name}/{version}/download")

    rust_docs = pathlib.Path(output(["rustc", "+stable", "--print", "sysroot"]).strip()) / "share/doc/rust"
    standard_library = notices / "rust-standard-library"
    shutil.copytree(rust_docs / "licenses", standard_library / "licenses")
    shutil.copyfile(rust_docs / "COPYRIGHT-library.html", standard_library / "COPYRIGHT-library.html")
    if linux:
        shutil.copyfile("/usr/share/doc/musl/copyright", notices / "musl-copyright.txt")
    shutil.copyfile(EXTRA_NOTICES / "SOURCES.md", notices / "supplemental-notice-sources.md")
    (directory / "THIRD_PARTY_NOTICES.txt").write_text("\n".join(summary) + "\n", encoding="utf-8")


def smoke_test(archive, executable, version):
    with tempfile.TemporaryDirectory() as temp:
        scratch = pathlib.Path(temp)
        if archive.endswith(".zip"):
            with zipfile.ZipFile(archive) as package:
                package.extractall(scratch)
        else:
            with tarfile.open(archive) as package:
                package.extractall(scratch, filter="data")
        binary = scratch / executable
        project = scratch / "example worktree"
        project.mkdir()
        (project / "example.rs").write_text("pub fn release_marker() {}\n", encoding="utf-8")
        database = scratch / "smoke.sqlite3"
        assert output([binary, "--version"]).strip() == f"repomind {version}"
        assert json.loads(output([binary, "index", "--repo", project, "--database", database]))["changed"] == 1
        launch = [binary, "serve", "--repo", project, "--database", database]
        requests = [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize",
             "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                        "clientInfo": {"name": "package-check", "version": "1"}}},
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
             "params": {"name": "repomind_search", "arguments": {"query": "release_marker"}}},
        ]
        replies = output(launch, input="".join(json.dumps(req) + "\n" for req in requests)).splitlines()
        result = json.loads(replies[-1])["result"]
        assert "example.rs:1-1" in result["content"][0]["text"], result
        output([binary, "setup", "--repo", project])
        assert (project / ".codex/config.toml").is_file()


def write_archive(package_dir, destination, windows):
    if not windows:
        return shutil.make_archive(str(destination), "gztar", root_dir=package_dir)
    archive = str(destination) + ".zip"
    # Cargo crate archives can contain source files dated before the ZIP epoch.
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, strict_timestamps=False) as package:
        for path in sorted(package_dir.rglob("*")):
            if path.is_file():
                package.write(path, path.relative_to(package_dir))
    return archive


def main(target):
    platform = PLATFORMS[target]
    windows = platform.startswith("windows")
    linux = platform.startswith("linux")
    metadata = cargo_metadata(target)
    package = next(pkg for pkg in metadata["packages"] if pkg["id"] == metadata["resolve"]["root"])
    version = package["version"]
    executable = "repomind.exe" if windows else "repomind"
    binary = pathlib.Path(metadata["target_directory"]) / target / "release" / executable
    if linux and re.search(r"\bINTERP\b", output(["readelf", "-l", binary])):
        raise RuntimeError("Linux release executable is dynamically linked")
    if platform.startswith("macos"):
        output(["codesign", "--verify", binary])
    dist = ROOT / "dist"
    dist.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory() as temp:
        package_dir = pathlib.Path(temp)
        shutil.copy2(binary, package_dir / executable)
        for filename in ["LICENSE", "README.md"]:
            shutil.copyfile(ROOT / filename, package_dir / filename)
        bundle_notices(metadata, package_dir, linux)
        archive = write_archive(package_dir, dist / f"repomind-v{version}-{platform}", windows)
    smoke_test(archive, executable, version)
    print(f"Packaged and checked {archive}")


if __name__ == "__main__":
    main(sys.argv[1])
