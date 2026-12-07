"""Exercise the built binary, not just its handler. Uses temporary data only.

python3 tests/wire_smoke.py <binary> <specific-bind-ip> [--sqlite]
"""
import http.client
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time

binary = str(Path(sys.argv[1]).resolve())
host = sys.argv[2]
key = "Sandbox-Key-AbC9"  # Test fixture, not a credential.
checks = 0


def request(port, method, path, body=None, token=key):
    conn = http.client.HTTPConnection(host, port, timeout=4)
    try:
        headers = {} if token is None else {"X-Api-Key": token}
        conn.request(method, path, body=body, headers=headers)
        response = conn.getresponse()
        return response.status, response.read().decode()
    finally:
        conn.close()


def expect(actual, expected):
    global checks
    assert actual == expected, (actual, expected)
    checks += 1


def start(path, cli_key=False, extra=()):
    with socket.socket() as sock:
        sock.bind((host, 0))
        port = sock.getsockname()[1]
    process = subprocess.Popen(
        [binary, "--bind", f"{host}:{port}", "--tenant", "test", "--data", str(path)]
        + (["--api-key", key] if cli_key else []) + list(extra),
        env={**os.environ, "PHYSIS_PLATFORM_API_KEY": key},
        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
    )
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise AssertionError(process.stderr.read().decode())
        try:
            if request(port, "GET", "/health")[0] == 200:
                return process, port
        except OSError:
            time.sleep(0.02)
    process.terminate()
    process.wait(timeout=5)
    raise AssertionError("server did not become ready")


def stop(process):
    process.terminate()
    process.wait(timeout=5)
    output = process.stderr.read().decode()
    process.stderr.close()
    return output


def refuse(path, extra, message, tenant="test"):
    before = path.read_bytes() if path.exists() else None
    result = subprocess.run(
        [binary, "--bind", f"{host}:0", "--tenant", tenant, "--data", str(path)] + list(extra),
        env={**os.environ, "PHYSIS_PLATFORM_API_KEY": key},
        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=4,
    )
    output = result.stderr.decode()
    expect(result.returncode != 0, True)
    expect(message in output, True)
    expect("listening on" in output, False)
    expect(path.read_bytes() if path.exists() else None, before)
    expect(key in output, False)
    expect("private-fixture-value" in output, False)


help_result = subprocess.run([binary, "--help"], capture_output=True, timeout=3)
expect(help_result.returncode, 0)
expect("--import-source" in help_result.stdout.decode(), True)
expect("SQLite metadata" in help_result.stdout.decode(), True)


with tempfile.TemporaryDirectory(prefix="platform-wire-") as tmp:
    data = Path(tmp) / "catalog.json"
    process, port = start(data, cli_key=True)
    try:
        before = data.read_bytes()
        second = subprocess.run(
            [binary, "--bind", f"{host}:0", "--tenant", "other", "--data", str(data)],
            env={**os.environ, "PHYSIS_PLATFORM_API_KEY": key},
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=3,
        )
        expect(second.returncode, 1)
        expect("catalog writer lock" in second.stderr.decode(), True)
        expect(data.read_bytes(), before)
        expect(request(port, "GET", "/v1/test/catalog", token=None)[0], 401)
        expect(request(port, "GET", "/v1/test/catalog", token=key.lower())[0], 401)
        expect(request(port, "GET", "/v1/other/catalog")[0], 403)
        expect(request(port, "GET", "/v1/test/catalog")[0], 200)
        body = json.dumps(dict(id="x", tenant_id="test", kind="dataset", source_ref="fixture",
                               owner="test", tags=[], props={}, created_at=0, updated_at=0))
        expect(request(port, "POST", "/v1/test/catalog", body)[0], 201)
        expect(json.loads(request(port, "GET", "/v1/test/catalog/x")[1])["id"], "x")
        expect(request(port, "POST", "/v1/test/catalog", body)[0], 409)
        expect(request(port, "POST", "/v1/test/catalog", "{")[0], 400)

        def raw_status(payload):
            with socket.create_connection((host, port), timeout=4) as sock:
                sock.sendall(payload)
                sock.shutdown(socket.SHUT_WR)
                with sock.makefile("rb") as response:
                    return int(response.readline().split(b" ")[1])

        expect(raw_status(b"POST /v1/test/catalog HTTP/1.1\r\nContent-Length: 1048577\r\n\r\n"), 413)
        expect(raw_status(b"POST /v1/test/catalog HTTP/1.1\r\nContent-Length: 2\r\n\r\n{"), 400)
        expect(raw_status(b"POST /v1/test/catalog HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\n{}"), 400)
        expect(raw_status(b"POST /v1/test/catalog HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"), 400)
        expect(raw_status(b"GET /health HTTP/1.1\r\nX-Large: " + b"x" * 8200 + b"\r\n\r\n"), 431)
        with socket.create_connection((host, port), timeout=7) as slow:
            slow.sendall(b"GET /health HTTP/1.1\r\nX-Slow: ")
            for _ in range(6):
                try:
                    slow.sendall(b"x")
                except OSError:
                    break
                time.sleep(1)
            try:
                slow.sendall(b"\r\n\r\n")
            except OSError:
                pass
            with slow.makefile("rb") as response:
                expect(int(response.readline().split(b" ")[1]), 400)
        expect(request(port, "GET", "/health")[0], 200)
    finally:
        stop(process)
    process, port = start(data)
    try:
        expect(request(port, "GET", "/v1/test/catalog/x")[0], 200)
        expect(request(port, "DELETE", "/v1/test/catalog/x")[0], 200)
    finally:
        stop(process)
    process, port = start(data)
    try:
        expect(request(port, "GET", "/v1/test/catalog/x")[0], 404)
    finally:
        stop(process)

with tempfile.TemporaryDirectory(prefix="platform-import-") as tmp:
    root = Path(tmp)
    data = root / "catalog.json"
    source = root / "assets.jsonl"
    source.write_text('{"id":"a","kind":"dataset","props":{"note":"private-fixture-value"}}\n'
                      '{"id":"b","kind":"pipeline"}\n')
    flags = ["--import-source", "jsonl", "--import-path", str(source)]
    process, port = start(data, extra=flags)
    try:
        refuse(data, flags, "catalog writer lock")
        expect(request(port, "GET", "/v1/test/catalog", token=None)[0], 401)
        items = json.loads(request(port, "GET", "/v1/test/catalog")[1])
        expect([item["id"] for item in items], ["a", "b"])
        expect(json.loads(request(port, "GET", "/v1/test/catalog/a")[1])["tenant_id"], "test")
    finally:
        output = stop(process)
    expect("imported 2 assets from jsonl" in output, True)
    expect("private-fixture-value" in output or key in output, False)
    process, port = start(data)
    try:
        expect(json.loads(request(port, "GET", "/v1/test/catalog")[1]), items)
    finally:
        stop(process)
    refuse(data, flags, "duplicate")
    refuse(data, flags + ["--role", "viewer"], "permission denied")
    refuse(data, ["--import-source", "jsonl"], "both --import-source and --import-path")
    refuse(data, ["--import-path", str(source)], "both --import-source and --import-path")
    refuse(data, ["--import-source", "jsonl", "--import-path"], "requires a value")
    refuse(data, ["--import-source", "jsonl", "--import-path", "--role", "editor"], "requires a value")
    refuse(data, ["--import-source", "rest", "--import-path", str(source)], "jsonl or sqlite")
    absent = ["--import-source", "jsonl", "--import-path", str(root / "absent.jsonl")]
    refuse(data, absent, "import discovery", tenant="new-tenant")
    refuse(root / "absent-catalog.json", absent, "import discovery", tenant="new-tenant")
    for content, message in [
        ('{"id":"fresh","kind":"dataset"}\n{bad\n', "malformed source metadata"),
        ('{"id":"fresh","kind":"dataset"}\n{"id":"bad","kind":"dataset","tags":"private-fixture-value"}\n', "malformed source metadata"),
        ('{"id":"fresh","kind":"dataset"}\n{"id":" ","kind":"dataset"}\n', "invalid entry"),
        ('{"id":"fresh","kind":"dataset"}\n{"id":"fresh","kind":"dataset"}\n', "duplicate"),
    ]:
        source.write_text(content)
        refuse(data, flags, message, tenant="new-tenant")
        refuse(root / "refused.json", flags, message, tenant="new-tenant")
    source.write_text("")
    refuse(data, flags + ["--role", "viewer"], "permission denied")
    refuse(root / "viewer-empty.json", flags + ["--role", "viewer"], "permission denied")
    empty = root / "empty.json"
    process, port = start(empty, extra=flags)
    try:
        expect(json.loads(request(port, "GET", "/v1/test/catalog")[1]), [])
    finally:
        expect("imported 0 assets from jsonl" in stop(process), True)
    expect(empty.exists(), True)
    expect(json.loads(empty.read_text())["tenants"]["test"]["id"], "test")

    db = root / "source.db"
    with sqlite3.connect(db) as connection:
        connection.executescript("CREATE TABLE widgets(id INTEGER); CREATE VIEW visible AS SELECT id FROM widgets;")
    before = db.read_bytes()
    sqlite_flags = ["--import-source", "sqlite", "--import-path", str(db)]
    if "--sqlite" in sys.argv[3:]:
        sqlite_data = root / "sqlite-catalog.json"
        process, port = start(sqlite_data, extra=sqlite_flags)
        try:
            items = json.loads(request(port, "GET", "/v1/test/catalog")[1])
            expect(sorted(item["props"]["name"] for item in items), ["visible", "widgets"])
            expect(sorted(item["props"]["sqlite_type"] for item in items), ["table", "view"])
            expect(request(port, "GET", f'/v1/test/catalog/{items[0]["id"]}')[0], 200)
        finally:
            expect("imported 2 assets from sqlite" in stop(process), True)
        process, port = start(sqlite_data)
        try:
            expect(json.loads(request(port, "GET", "/v1/test/catalog")[1]), items)
        finally:
            stop(process)
        refuse(sqlite_data, sqlite_flags, "duplicate")
        wal_dir = root / "wal"
        wal_dir.mkdir()
        wal = wal_dir / "source.db"
        with sqlite3.connect(wal) as connection:
            connection.execute("PRAGMA journal_mode=WAL")
            connection.execute("CREATE TABLE wal_table(id INTEGER)")
        wal_before = {p.name: p.read_bytes() for p in wal_dir.iterdir()}
        refuse(data, ["--import-source", "sqlite", "--import-path", str(wal)], "WAL")
        expect({p.name: p.read_bytes() for p in wal_dir.iterdir()}, wal_before)
    else:
        refuse(data, sqlite_flags, "sqlite feature")
    expect(db.read_bytes(), before)

print(f"PASS: {checks} real TCP/startup checks, including atomic import, restart and refusal preservation")
