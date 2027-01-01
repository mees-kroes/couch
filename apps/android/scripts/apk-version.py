#!/usr/bin/env python3
"""Prints "<versionCode> <versionName>" of an APK. Needs nothing but Python: no Android SDK, no Docker.

An APK is a zip file, and its AndroidManifest.xml is in Android's own binary form: a list of chunks, each with a
type, the size of its head and its whole size. Three kinds matter here: the texts, the numbers of the attributes,
and the first element, <manifest>, which holds the two values.
"""
import struct
import sys
import zipfile

TEXTS, ATTRIBUTE_NUMBERS, ELEMENT = 0x0001, 0x0180, 0x0102
VERSION_CODE, VERSION_NAME = 0x0101021B, 0x0101021C  # android.R.attr
TEXT, UTF_8 = 0x03, 0x0100
MANIFEST_BYTES_MAX = 4 * 1024 * 1024


def texts_of(chunk):
    count, _, flags, start = struct.unpack_from("<4I", chunk, 8)
    found = []
    for (offset,) in struct.iter_unpack("<I", chunk[28 : 28 + 4 * count]):
        at = start + offset
        if flags & UTF_8:  # two lengths of one or two bytes each: letters, then bytes
            at += 2 if chunk[at] & 0x80 else 1
            length = chunk[at]
            at += 1
            if length & 0x80:
                length = (length & 0x7F) << 8 | chunk[at]
                at += 1
            found.append(chunk[at : at + length].decode("utf-8", "replace"))
        else:
            (length,) = struct.unpack_from("<H", chunk, at)
            at += 2
            if length & 0x8000:
                length = (length & 0x7FFF) << 16 | struct.unpack_from("<H", chunk, at)[0]
                at += 2
            found.append(chunk[at : at + 2 * length].decode("utf-16-le", "replace"))
    return found


def version_of(manifest):
    texts, numbers = [], ()
    at = struct.unpack_from("<H", manifest, 2)[0]
    while at + 8 <= len(manifest):
        kind, head, size = struct.unpack_from("<HHI", manifest, at)
        chunk = manifest[at : at + size]
        if size < 8 or len(chunk) < size:
            break
        if kind == TEXTS:
            texts = texts_of(chunk)
        elif kind == ATTRIBUTE_NUMBERS:
            numbers = struct.unpack_from(f"<{(size - head) // 4}I", chunk, head)
        elif kind == ELEMENT:
            start, step, count = struct.unpack_from("<3H", chunk, head + 8)
            code = name = None
            for index in range(count):
                attribute = head + start + index * step
                _, which, _, _, value_kind, value = struct.unpack_from("<3IHxBI", chunk, attribute)
                number = numbers[which] if which < len(numbers) else 0
                if number == VERSION_CODE:
                    code = value
                elif number == VERSION_NAME and value_kind == TEXT:
                    name = texts[value]
            return code, name
        at += size
    return None, None


def main():
    if len(sys.argv) != 2:
        raise SystemExit("Usage: apk-version.py <apk-path>")
    try:
        with zipfile.ZipFile(sys.argv[1]) as apk:
            with apk.open("AndroidManifest.xml") as file:
                code, name = version_of(file.read(MANIFEST_BYTES_MAX))
    except (OSError, KeyError, zipfile.BadZipFile, struct.error, IndexError) as problem:
        raise SystemExit(f"This is not an APK that can be read: {problem}") from None
    if not code:
        raise SystemExit("This APK does not say which version it is. Set COUCH_VERSION_CODE and COUCH_VERSION_NAME.")
    print(code, name or f"0.{code}")


main()
