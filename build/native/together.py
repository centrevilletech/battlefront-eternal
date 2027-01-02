#!/usr/bin/env python3
"""Run independent packaging commands at the same time and fail if any of them fails.

    python3 build/native/together.py -- COMMAND ARGS... -- COMMAND ARGS... [-- ...]

The release jobs make a platform's packages from one staged tree: the installers, the server
archive and the update payload each read it and write their own file, so they need not wait for
each other. Each command's output is printed whole, in the order given, when it ends; the exit
status is 0 only when every command exited 0."""
import subprocess
import sys
import threading
import time


def split(argv):
    commands, current = [], None
    for word in argv:
        if word == "--":
            current = []
            commands.append(current)
        elif current is None:
            raise SystemExit(f"together.py: a command starts with --, not {word!r}")
        else:
            current.append(word)
    if not commands or not all(commands):
        raise SystemExit("usage: together.py -- COMMAND ARGS... [-- COMMAND ARGS...]")
    return commands


def run_all(commands, out=sys.stdout):
    """Start every command, wait for all of them, print each one's output in order. The commands
    that failed, as (command, exit status)."""
    results = [None] * len(commands)

    def one(index, command):
        started = time.monotonic()
        try:
            proc = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            results[index] = (proc.returncode, proc.stdout, time.monotonic() - started)
        except OSError as error:
            results[index] = (127, f"{error}\n".encode(), time.monotonic() - started)

    threads = [threading.Thread(target=one, args=(index, command)) for index, command in enumerate(commands)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    failed = []
    for command, (status, output, seconds) in zip(commands, results):
        out.write(f"==> {' '.join(command)} (exit {status}, {seconds:.1f} s)\n")
        out.flush()
        out.buffer.write(output) if hasattr(out, "buffer") else out.write(output.decode("utf-8", "replace"))
        out.flush()
        if status != 0:
            failed.append((command, status))
    return failed


def main(argv=None):
    failed = run_all(split(sys.argv[1:] if argv is None else argv))
    for command, status in failed:
        print(f"error: exit {status}: {' '.join(command)}", file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
