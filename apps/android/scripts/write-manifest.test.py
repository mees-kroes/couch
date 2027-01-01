#!/usr/bin/env python3
"""Checks apk-version.py and write-manifest.sh with small made-up APKs. Needs Python 3 and Bash, no Docker."""
import hashlib
import json
import os
import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
CODE, NAME, OTHER = 0x0101021B, 0x0101021C, 0x01010572  # android.R.attr
NOTHING = 0xFFFFFFFF


def chunk(kind, head, body):
    return struct.pack("<HHI", kind, 8 + len(head), 8 + len(head) + len(body)) + head + body


def texts(words, utf_8):
    data, offsets = b"", []
    for word in words:
        offsets.append(len(data))
        if utf_8:
            raw = word.encode()
            for length in (len(word), len(raw)):
                data += bytes([0x80 | length >> 8, length & 0xFF]) if length > 0x7F else bytes([length])
            data += raw + b"\0"
        else:
            data += struct.pack("<H", len(word)) + word.encode("utf-16-le") + b"\0\0"
    data += b"\0" * (-len(data) % 4)
    table = struct.pack(f"<{len(offsets)}I", *offsets)
    head = struct.pack("<5I", len(words), 0, 0x100 if utf_8 else 0, 28 + len(table), 0)
    return chunk(0x0001, head, table + data)


def manifest(attributes, utf_8=False, extra=()):
    """attributes: (number, value) in the order they stand in the file. A text value goes in as a text."""
    words = [f"name{index}" for index in range(len(attributes))]
    values = b""
    for index, (_, value) in enumerate(attributes):
        if isinstance(value, str):
            kind, value = 0x03, len(words) + len(extra)
            words_at = value
            extra = (*extra, attributes[index][1])
            values += struct.pack("<3IHxBI", NOTHING, index, words_at, 8, kind, words_at)
        else:
            values += struct.pack("<3IHxBI", NOTHING, index, NOTHING, 8, 0x10, value)
    all_words = [*words, *extra, "manifest"]
    # texts were numbered as if `extra` came right after the names, which is how all_words is built
    element = struct.pack("<II", NOTHING, len(all_words) - 1) + struct.pack("<6H", 20, 20, len(attributes), 0, 0, 0)
    body = (
        texts(all_words, utf_8)
        + chunk(0x0180, b"", struct.pack(f"<{len(attributes)}I", *(number for number, _ in attributes)))
        + chunk(0x0100, struct.pack("<II", 1, NOTHING), struct.pack("<II", NOTHING, NOTHING))
        + chunk(0x0102, struct.pack("<II", 2, NOTHING), element + values)
    )
    return chunk(0x0003, b"", body)


class Published(unittest.TestCase):
    def setUp(self):
        self.box = tempfile.TemporaryDirectory()
        self.addCleanup(self.box.cleanup)
        self.at = Path(self.box.name)
        # Whoever only downloaded the APK never built our Docker image: the scripts may not need it.
        (self.at / "bin").mkdir()
        docker = self.at / "bin" / "docker"
        docker.write_text(f"#!/bin/sh\ntouch {self.at}/docker-was-asked\nexit 125\n")
        docker.chmod(0o755)

    def apk(self, content, name="AndroidManifest.xml"):
        path = self.at / "some app.apk"
        with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as file:
            file.writestr(name, content)
        return path

    def run_it(self, *command, **settings):
        env = {"PATH": f"{self.at}/bin:{os.environ['PATH']}", **settings}
        return subprocess.run([str(part) for part in command], capture_output=True, text=True, env=env, check=False)

    def version(self, content):
        return self.run_it(sys.executable, "-I", HERE / "apk-version.py", self.apk(content))

    def test_both_ways_to_write_texts(self):
        for utf_8 in (False, True):
            found = self.version(manifest([(CODE, 10203), (NAME, "1.2.3")], utf_8))
            self.assertEqual((found.returncode, found.stdout), (0, "10203 1.2.3\n"), found.stderr)

    def test_other_attributes_and_long_texts_in_between(self):
        for utf_8 in (False, True):
            long = "é" * 90 + "x" * 200
            found = self.version(manifest([(OTHER, 35), (NAME, "0.7"), (OTHER, long), (CODE, 8)], utf_8, (long,)))
            self.assertEqual((found.returncode, found.stdout), (0, "8 0.7\n"), found.stderr)

    def test_without_a_name_it_makes_one(self):
        self.assertEqual(self.version(manifest([(CODE, 8)])).stdout, "8 0.8\n")

    def test_what_is_no_app_says_so(self):
        whole = manifest([(CODE, 8), (NAME, "0.7")])
        for content in (b"", b"<manifest/>", whole[:40], whole[:-12], manifest([(NAME, "0.7")]), os.urandom(400)):
            found = self.version(content)
            self.assertEqual((found.returncode, found.stdout), (1, ""), content[:20])
            self.assertIn("APK", found.stderr)
            self.assertNotIn("Traceback", found.stderr)

    def test_an_apk_from_somewhere_else_is_published_without_docker(self):
        apk = self.apk(manifest([(CODE, 10000), (NAME, "1.0.0")]))
        done = self.run_it("bash", HERE / "write-manifest.sh", apk, self.at / "web root")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertFalse((self.at / "docker-was-asked").exists())
        app = self.at / "web root" / "app"
        raw = apk.read_bytes()
        self.assertEqual(
            json.loads((app / "android.json").read_text()),
            {
                "version_code": 10000,
                "version_name": "1.0.0",
                "file": "couch-10000.apk",
                "size": len(raw),
                "sha256": hashlib.sha256(raw).hexdigest(),
            },
        )
        for name in ("couch-10000.apk", "couch.apk", "../tv.apk"):
            self.assertEqual((app / name).read_bytes(), raw, name)
        self.assertTrue((app / "index.html").exists())

    def test_a_number_given_by_hand_goes_first(self):
        apk = self.apk(manifest([(CODE, 3), (NAME, "0.3")]))
        done = self.run_it("bash", HERE / "write-manifest.sh", apk, self.at / "out", COUCH_VERSION_CODE="9")
        self.assertEqual(done.returncode, 0, done.stderr)
        made = json.loads((self.at / "out" / "app" / "android.json").read_text())
        self.assertEqual((made["version_code"], made["version_name"]), (9, "0.3"))

    def test_nothing_is_published_without_a_word(self):
        broken = self.apk(b"no manifest at all")
        for asked in ([broken], [self.at / "nowhere" / "x.apk"], []):
            done = self.run_it("bash", HERE / "write-manifest.sh", *asked, *([self.at / "out"] if asked else []))
            self.assertEqual(done.returncode, 1)
            self.assertTrue(done.stderr.strip(), asked)
            self.assertFalse((self.at / "out" / "app" / "android.json").exists())


if __name__ == "__main__":
    unittest.main()
