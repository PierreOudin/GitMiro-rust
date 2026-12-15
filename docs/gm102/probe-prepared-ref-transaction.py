#!/usr/bin/env python3
"""Exercise update-ref's interactive prepared-transaction lock on this Git build."""

import pathlib
import argparse
import queue
import subprocess
import tempfile
import threading


def run(repo: str, *args: str) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(["git", *args], cwd=repo, capture_output=True)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--object-format", choices=("sha1", "sha256"), default="sha1")
    parser.add_argument("--ref-format", choices=("files", "reftable"), default="files")
    args = parser.parse_args()
    print(subprocess.run(["git", "--version"], check=True, capture_output=True).stdout.decode().strip())
    with tempfile.TemporaryDirectory(prefix="gm102-prepared-") as repo:
        root = pathlib.Path(repo)
        init = ["init", "-q", f"--object-format={args.object_format}"]
        if args.ref_format == "reftable":
            init.append("--ref-format=reftable")
        initialized = run(repo, *init)
        if initialized.returncode:
            print("backend/object format unavailable:", initialized.stderr.decode().strip())
            return
        print("object format:", args.object_format, "ref backend:", args.ref_format)
        run(repo, "config", "user.name", "GM-102 probe")
        run(repo, "config", "user.email", "gm102@example.invalid")
        (root / "fixture").write_text("probe\n", encoding="utf-8")
        run(repo, "add", "fixture")
        run(repo, "commit", "-qm", "fixture")
        oid = run(repo, "rev-parse", "HEAD").stdout.strip()
        zero = b"0" * len(oid)
        ref = b"refs/tags/prepared-probe"
        child = subprocess.Popen(
            ["git", "update-ref", "--stdin"], cwd=repo,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            bufsize=0,
        )
        assert child.stdin is not None and child.stdout is not None and child.stderr is not None
        out: queue.Queue[bytes] = queue.Queue()
        err: queue.Queue[bytes] = queue.Queue()
        threading.Thread(target=lambda: [out.put(line) for line in iter(child.stdout.readline, b"")], daemon=True).start()
        threading.Thread(target=lambda: [err.put(line) for line in iter(child.stderr.readline, b"")], daemon=True).start()

        def send(command: bytes) -> None:
            print(">", command.decode())
            child.stdin.write(command + b"\n")
            child.stdin.flush()

        def expect(response: bytes) -> None:
            actual = out.get(timeout=10).strip()
            print("<", actual.decode())
            if actual != response:
                raise RuntimeError(f"Expected {response!r}, received {actual!r}")

        try:
            send(b"start")
            expect(b"start: ok")
            send(b"option no-deref")
            send(b"update " + ref + b" " + oid + b" " + zero)
            send(b"prepare")
            expect(b"prepare: ok")

            symbolic = run(repo, "symbolic-ref", "--quiet", "--no-recurse", ref.decode())
            print("symbolic-ref exit:", symbolic.returncode)
            symbolic_write = run(repo, "symbolic-ref", ref.decode(), "refs/heads/main")
            print("competing symbolic-ref exit:", symbolic_write.returncode)
            print("competing symbolic-ref stderr:", symbolic_write.stderr.decode().strip())
            if symbolic_write.returncode == 0:
                raise RuntimeError("symbolic-ref changed a prepared ref")
            competitor = run(repo, "update-ref", "--no-deref", ref.decode(), oid.decode(), zero.decode())
            print("competing create exit:", competitor.returncode)
            print("competing create stderr:", competitor.stderr.decode().strip())
            if competitor.returncode == 0:
                raise RuntimeError("A second Git client changed the prepared ref")

            send(b"abort")
            expect(b"abort: ok")
            child.stdin.close()
            if child.wait(timeout=10) != 0:
                raise RuntimeError("update-ref exited unsuccessfully")
            state = run(repo, "show-ref", "--verify", "--quiet", ref.decode())
            print("ref after abort:", "present" if state.returncode == 0 else "absent")
            if state.returncode != 1:
                raise RuntimeError("Abort did not preserve the initial absent state")

            released = run(repo, "update-ref", ref.decode(), oid.decode(), zero.decode())
            print("create after abort (lock release):", released.returncode)
            if released.returncode != 0:
                raise RuntimeError("Prepared transaction did not release its ref lock")
        except BaseException:
            if child.poll() is None:
                try:
                    child.stdin.write(b"abort\n")
                    child.stdin.flush()
                    child.stdin.close()
                    child.wait(timeout=3)
                except (BrokenPipeError, OSError, subprocess.TimeoutExpired):
                    child.kill()
                    child.wait()
            detail = err.get_nowait().decode(errors="replace") if not err.empty() else ""
            if detail:
                print("update-ref stderr:", detail)
            raise


if __name__ == "__main__":
    main()
