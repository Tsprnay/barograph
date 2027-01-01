"""Puts a table with the VirusTotal results of the released files into the release notes.

Files that VirusTotal does not know are uploaded. Files that Microsoft flags are scanned
again once their last scan is eight hours old: false alarms often go away with newer
definitions.
"""

import argparse
import hashlib
import json
import os
import sys
import time
import urllib.error
import urllib.request
import uuid
from pathlib import Path

API = "https://www.virustotal.com/api/v3"
PAGE = "https://www.virustotal.com/gui/file"
INTERVAL = 16  # the public API takes 4 requests per minute
RESCAN_AFTER = 8 * 3600
ENGINE = "Microsoft"
BEGIN, END = "<!-- virustotal -->", "<!-- /virustotal -->"
IN_PROGRESS = "scan in progress"


class Client:
    def __init__(self, key):
        self.key = key
        self.next_slot = 0.0

    def request(self, path, data=None, content_type=None):
        for attempt in range(5):
            time.sleep(max(0.0, self.next_slot - time.monotonic()))
            self.next_slot = time.monotonic() + INTERVAL
            request = urllib.request.Request(f"{API}/{path}", data=data, headers={"x-apikey": self.key})
            if content_type:
                request.add_header("content-type", content_type)
            try:
                with urllib.request.urlopen(request, timeout=300) as response:
                    return json.load(response)["data"]
            except urllib.error.HTTPError as error:
                if attempt == 4 or (error.code != 429 and error.code < 500):
                    raise
                print(f"HTTP {error.code}, waiting a minute", flush=True)
                self.next_slot = time.monotonic() + 60

    def known(self, digest):
        """What the page of a file shows, or None if there is no such page."""
        try:
            return self.request(f"files/{digest}")["attributes"]
        except urllib.error.HTTPError as error:
            if error.code == 404:
                return None
            raise

    def upload(self, path):
        boundary = uuid.uuid4().hex
        head = (
            f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="{path.name}"\r\n'
            "Content-Type: application/octet-stream\r\n\r\n"
        )
        body = head.encode() + path.read_bytes() + f"\r\n--{boundary}--\r\n".encode()
        return self.request("files", body, f"multipart/form-data; boundary={boundary}")["id"]

    def rescan(self, digest):
        return self.request(f"files/{digest}/analyse", b"")["id"]

    def finished(self, scan):
        return self.request(f"analyses/{scan}")["attributes"]["status"] == "completed"


def flagged(attributes):
    """The engines that raise an alarm, with the name they give it."""
    results = (attributes or {}).get("last_analysis_results", {})
    return {e: r.get("result") for e, r in sorted(results.items()) if r["category"] in ("malicious", "suspicious")}


def update(client, files, now, wait=900):
    """The current results by file name; None while VirusTotal is still at it."""
    digests = {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in files}
    results, scans = {}, {}
    for path in files:
        name, digest = path.name, digests[path.name]
        results[name] = client.known(digest)
        if results[name] is None:
            scans[name] = client.upload(path)
        elif ENGINE in flagged(results[name]) and now - results[name].get("last_analysis_date", 0) >= RESCAN_AFTER:
            print(f"{name}: flagged by {ENGINE}, scanning again", flush=True)
            scans[name] = client.rescan(digest)
    deadline = time.monotonic() + wait
    while scans and time.monotonic() < deadline:
        for name, scan in list(scans.items()):
            if client.finished(scan):
                results[name] = client.known(digests[name])
                del scans[name]
        if scans:
            time.sleep(60)
    return {name: (digest, results[name]) for name, digest in digests.items()}


def table(results):
    lines = [BEGIN, "", "| File | VirusTotal |", "| --- | --- |"]
    notes = []
    for name, (digest, attributes) in sorted(results.items()):
        stats = (attributes or {}).get("last_analysis_stats", {})
        alarms = stats.get("malicious", 0) + stats.get("suspicious", 0)
        total = alarms + stats.get("undetected", 0) + stats.get("harmless", 0)
        verdict = f"{alarms} / {total}" if total else IN_PROGRESS
        lines.append(f"| `{name}` | [{verdict}]({PAGE}/{digest}) |")
        if engines := flagged(attributes):
            notes += ["", f"`{name}` was flagged by " + ", ".join(f"{e}: {r}" for e, r in engines.items())]
    return "\n".join([*lines, *notes, "", END])


def replace_table(notes, text):
    """Swaps the table in the notes, or adds it at the top."""
    start, end = notes.find(BEGIN), notes.find(END)
    if start < 0 or end < start:
        return f"{text}\n\n{notes}"
    return notes[:start] + text + notes[end + len(END) :]


def needs_update(notes):
    start, end = notes.find(BEGIN), notes.find(END)
    old = notes[start:end]
    return start < 0 or IN_PROGRESS in old or f"{ENGINE}:" in old


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("notes", type=Path, help="release notes, changed in place")
    parser.add_argument("files", type=Path, nargs="*")
    parser.add_argument("--check", action="store_true", help="only tell whether the table can change, as exit code")
    options = parser.parse_args()
    notes = options.notes.read_text(encoding="utf-8")
    if options.check:
        sys.exit(not needs_update(notes))
    results = update(Client(os.environ["VT_API_KEY"]), options.files, time.time())
    text = table(results)
    print(text)
    options.notes.write_text(replace_table(notes, text), encoding="utf-8")


if __name__ == "__main__":
    main()
