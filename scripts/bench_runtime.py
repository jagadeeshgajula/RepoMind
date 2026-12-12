"""Measure RepoMind CLI and stdio latency on a disposable local worktree."""

import json
import pathlib
import platform
import statistics
import subprocess
import sys
import tempfile
import time


def measure(label, operation, runs=30):
    elapsed = []
    responses = []
    for _ in range(runs):
        start = time.perf_counter()
        response = operation()
        elapsed.append((time.perf_counter() - start) * 1_000)
        responses.append(len(response))
    elapsed.sort()
    print(f"{label}: n={runs}, p50={statistics.median(elapsed):.1f}ms, "
          f"p95={elapsed[(95 * runs + 99) // 100 - 1]:.1f}ms, "
          f"mean response={statistics.mean(responses):.0f} bytes")


def peak_rss(pid):
    if platform.system() == "Linux":
        for line in pathlib.Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmHWM:"):
                return int(line.split()[1])
    if platform.system() == "Windows":
        import ctypes as c
        from ctypes import wintypes as w

        class Counters(c.Structure):
            _fields_ = [("size", w.DWORD), ("faults", w.DWORD)] + [
                (n, c.c_size_t) for n in ("peak", "working", "peak_paged", "paged",
                                         "peak_nonpaged", "nonpaged", "pagefile", "peak_pagefile")
            ]

        kernel = c.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.argtypes = (w.DWORD, w.BOOL, w.DWORD)
        kernel.OpenProcess.restype = w.HANDLE
        kernel.CloseHandle.argtypes = (w.HANDLE,)
        status = kernel.K32GetProcessMemoryInfo
        status.argtypes = (w.HANDLE, c.POINTER(Counters), w.DWORD)
        handle = kernel.OpenProcess(0x1000, False, pid)
        if handle:
            try:
                counters = Counters()
                counters.size = c.sizeof(counters)
                if status(handle, c.byref(counters), counters.size):
                    return counters.peak // 1024
            finally:
                kernel.CloseHandle(handle)
    return None


def main(binary):
    with tempfile.TemporaryDirectory(prefix="repomind-runtime-") as scratch:
        root = pathlib.Path(scratch) / "repo"
        root.mkdir()
        db = root.parent / "index.sqlite3"

        def cli(command, *args):
            return subprocess.check_output(
                [binary, command, "--repo", str(root), "--database", str(db), *args],
                timeout=30,
            )

        for n in range(500):
            (root / f"file{n:03}.rs").write_text(f"pub fn example_{n}() {{}}\n", encoding="utf-8")
        print(f"{platform.platform()}; {platform.machine()}; 500 source files; o200k/450")
        measure("CLI startup (--version)", lambda: subprocess.check_output([binary, "--version"], timeout=30))
        measure("Cold full index", lambda: cli("index"), runs=1)
        measure("Warm full reconciliation", lambda: cli("index"))
        measure("CLI search", lambda: cli("search", "--budget", "450", "example_499"))
        measure("Targeted inspect", lambda: cli("inspect", "file499.rs"))
        with subprocess.Popen([binary, "serve", "--repo", str(root), "--database", str(db)],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as server:
            request_id = 0

            def call(method, params):
                nonlocal request_id
                request_id += 1
                message = {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params}
                server.stdin.write(json.dumps(message).encode() + b"\n")
                server.stdin.flush()
                line = server.stdout.readline()
                response = json.loads(line)
                assert response["id"] == request_id and "error" not in response, response
                return line, response["result"]

            def tool(name, arguments):
                return call("tools/call", {"name": name, "arguments": arguments})

            call("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}})
            server.stdin.write(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
            server.stdin.flush()
            deadline = time.monotonic() + 10
            while True:
                _, result = tool("repomind_status", {})
                if json.loads(result["content"][0]["text"])["state"] == "ready":
                    break
                if time.monotonic() >= deadline:
                    raise RuntimeError("MCP server did not become ready")
                time.sleep(0.025)

            def search(query="example_499"):
                return tool("repomind_search", {"query": query, "budget": 450})

            search()
            measure("Persistent MCP search", lambda: search()[0])
            peak = peak_rss(server.pid)
            print(f"MCP process peak RSS: {peak} KiB" if peak is not None else "Peak RSS unavailable on this host")
            changed = root / "file499.rs"
            start = time.perf_counter()
            changed.write_text("pub fn changed_marker() {}\n", encoding="utf-8")
            while True:
                old = search()[1]["content"][0]["text"]
                assert "pub fn example_499" not in old
                new = search("changed_marker")[1]["content"][0]["text"]
                if "pub fn changed_marker" in new:
                    break
                if time.perf_counter() - start > 10:
                    raise RuntimeError("Updated source did not become visible")
                time.sleep(0.025)
            print(f"Edit to MCP visibility: {(time.perf_counter() - start) * 1_000:.1f} ms")
            server.stdin.close()
            assert server.wait(timeout=10) == 0


if __name__ == "__main__":
    main(sys.argv[1])
