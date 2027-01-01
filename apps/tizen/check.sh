#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 || "$1" == "-h" || "$1" == "--help" ]]; then
  echo "Usage: $0 <path-to-wgt>" >&2
  exit 2
fi

exec python3 - "$1" <<'PY'
import base64
import hashlib
import os
import re
import sys
import urllib.parse
import zipfile
from xml.dom import minidom
from xml.etree import ElementTree as ET

try:
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes
    from cryptography.hazmat.primitives.asymmetric import padding, rsa
except ImportError:
    sys.exit("check.sh needs Python's cryptography package, for example: sudo apt install python3-cryptography")

W3C_WIDGET_NS = "http://www.w3.org/ns/widgets"
TIZEN_WIDGET_NS = "http://tizen.org/ns/widgets"
DS_NS = "http://www.w3.org/2000/09/xmldsig#"
DSP_NS = "http://www.w3.org/2009/xmldsig-properties"

DIGEST_ALGS = {
    "http://www.w3.org/2001/04/xmlenc#sha256": ("sha256", hashlib.sha256),
    "http://www.w3.org/2001/04/xmlenc#sha512": ("sha512", hashlib.sha512),
}

SIG_ALGS = {
    "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256": ("rsa-sha256", hashes.SHA256()),
    "http://www.w3.org/2001/04/xmldsig-more#rsa-sha512": ("rsa-sha512", hashes.SHA512()),
}

EXPECTED_PKG_ID = "CouchTV001"
EXPECTED_APP_ID = "CouchTV001.Couch"
MAX_TV_TIZEN_VERSION = (4, 0)

FORBIDDEN_EXTS = (".p12", ".pfx", ".pem", ".key", ".cer", ".crt", ".pass", ".pwd", ".sh")
FORBIDDEN_NAMES = {"profiles.xml", "dockerfile", "readme.md", "author.p12", "author.pass"}


def fail(msg):
    print(f"FAIL: {msg}", file=sys.stderr)
    sys.exit(1)


def ok(msg):
    print(f"OK: {msg}")


def escape_text(text):
    return (
        text.replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace("\r", "&#xD;")
    )


def escape_attr(val):
    return (
        val.replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace('"', "&quot;")
        .replace("\t", "&#x9;")
        .replace("\n", "&#xA;")
        .replace("\r", "&#xD;")
    )


def collect_in_scope_ns(node):
    """Collect inherited namespace declarations from ancestors up to document root."""
    chain = []
    cur = node.parentNode
    while cur is not None and cur.nodeType == minidom.Node.ELEMENT_NODE:
        chain.append(cur)
        cur = cur.parentNode
    ns = {"": ""}
    for elem in reversed(chain):
        if elem.attributes:
            for i in range(elem.attributes.length):
                attr = elem.attributes.item(i)
                if attr.name == "xmlns":
                    ns[""] = attr.value
                elif attr.name.startswith("xmlns:"):
                    ns[attr.name.split(":", 1)[1]] = attr.value
    return ns


def canonicalize_node(node, exclusive=False, rendered_ns=None, in_scope_ns=None):
    """W3C C14N 1.1 / Exclusive C14N serialization for an element subtree."""
    if rendered_ns is None:
        rendered_ns = {"": ""}
    if in_scope_ns is None:
        in_scope_ns = collect_in_scope_ns(node)

    if node.nodeType == minidom.Node.TEXT_NODE:
        return escape_text(node.data)
    if node.nodeType == minidom.Node.CDATA_SECTION_NODE:
        return escape_text(node.data)
    if node.nodeType != minidom.Node.ELEMENT_NODE:
        return ""

    cur_in_scope = dict(in_scope_ns)
    cur_rendered = dict(rendered_ns)
    normal_attrs = []

    if node.attributes:
        for i in range(node.attributes.length):
            attr = node.attributes.item(i)
            if attr.name == "xmlns":
                cur_in_scope[""] = attr.value
            elif attr.name.startswith("xmlns:"):
                cur_in_scope[attr.name.split(":", 1)[1]] = attr.value
            else:
                normal_attrs.append(attr)

    ns_to_render = {}
    if exclusive:
        # Exclusive C14N: render only namespaces visibly utilized by this element or its attributes.
        used_prefixes = set()
        if node.prefix:
            used_prefixes.add(node.prefix)
        else:
            used_prefixes.add("")
        for attr in normal_attrs:
            if attr.prefix and attr.prefix != "xml":
                used_prefixes.add(attr.prefix)
        for pfx in used_prefixes:
            uri = cur_in_scope.get(pfx, "")
            if cur_rendered.get(pfx, "") != uri:
                ns_to_render[pfx] = uri
                cur_rendered[pfx] = uri
    else:
        # Inclusive C14N 1.1: render all in-scope namespaces that differ from rendered state.
        for pfx, uri in cur_in_scope.items():
            if cur_rendered.get(pfx, "") != uri:
                if pfx == "" and uri == "" and "" not in rendered_ns:
                    continue
                ns_to_render[pfx] = uri
                cur_rendered[pfx] = uri

    parts = ["<", node.tagName]
    # Namespace declarations come first: default xmlns, then sorted prefixes.
    if "" in ns_to_render:
        parts.append(f' xmlns="{escape_attr(ns_to_render[""])}"')
    for pfx in sorted(p for p in ns_to_render if p != ""):
        parts.append(f' xmlns:{pfx}="{escape_attr(ns_to_render[pfx])}"')

    normal_attrs.sort(key=lambda a: (a.namespaceURI or "", a.localName or a.name))
    for attr in normal_attrs:
        parts.append(f' {attr.name}="{escape_attr(attr.value)}"')
    parts.append(">")

    for child in node.childNodes:
        parts.append(canonicalize_node(child, exclusive=exclusive, rendered_ns=cur_rendered, in_scope_ns=cur_in_scope))

    parts.append(f"</{node.tagName}>")
    return "".join(parts)


def parse_version_tuple(ver_str):
    if not re.fullmatch(r"\d+(?:\.\d+)*", ver_str or ""):
        fail(f"invalid version format: {ver_str!r}")
    return tuple(int(p) for p in ver_str.split("."))


def check_config_xml(zf, files_map):
    if "config.xml" not in files_map:
        fail("config.xml missing from package")
    try:
        root = ET.fromstring(files_map["config.xml"])
    except ET.ParseError as exc:
        fail(f"config.xml is not well-formed XML: {exc}")

    if root.tag != f"{{{W3C_WIDGET_NS}}}widget":
        fail(f"unexpected root element in config.xml: {root.tag}")

    widget_id = root.attrib.get("id", "").strip()
    widget_ver = root.attrib.get("version", "").strip()
    if not widget_id:
        fail("config.xml missing widget id attribute")
    if not re.fullmatch(r"\d+\.\d+\.\d+", widget_ver):
        fail(f"config.xml widget version must be X.Y.Z, got {widget_ver!r}")

    app_el = root.find(f"{{{TIZEN_WIDGET_NS}}}application")
    if app_el is None:
        fail("config.xml missing <tizen:application>")

    pkg_id = app_el.attrib.get("package", "")
    app_id = app_el.attrib.get("id", "")
    req_ver = app_el.attrib.get("required_version", "")

    if not re.fullmatch(r"[A-Za-z0-9]{10}", pkg_id):
        fail(f"tizen:application package must be 10 alphanumeric chars, got {pkg_id!r}")
    if pkg_id != EXPECTED_PKG_ID:
        fail(f"tizen:application package mismatch: expected {EXPECTED_PKG_ID!r}, got {pkg_id!r}")
    if app_id != EXPECTED_APP_ID or not app_id.startswith(pkg_id + "."):
        fail(f"tizen:application id mismatch: expected {EXPECTED_APP_ID!r}, got {app_id!r}")

    req_tuple = parse_version_tuple(req_ver)
    if req_tuple > MAX_TV_TIZEN_VERSION:
        fail(f"required_version {req_ver} is higher than TV Tizen 4.0")

    content_el = root.find(f"{{{W3C_WIDGET_NS}}}content")
    icon_el = root.find(f"{{{W3C_WIDGET_NS}}}icon")
    profile_el = root.find(f"{{{TIZEN_WIDGET_NS}}}profile")
    if content_el is None or not content_el.attrib.get("src"):
        fail("config.xml missing <content src=...>")
    if content_el.attrib["src"] not in files_map:
        fail(f"content src {content_el.attrib['src']!r} not in package")
    if icon_el is None or not icon_el.attrib.get("src"):
        fail("config.xml missing <icon src=...>")
    if icon_el.attrib["src"] not in files_map:
        fail(f"icon src {icon_el.attrib['src']!r} not in package")
    if profile_el is None or profile_el.attrib.get("name") != "tv-samsung":
        fail("config.xml missing <tizen:profile name=\"tv-samsung\"/>")

    ok(
        f"config.xml valid: app_id={app_id}, package={pkg_id} (10 chars), "
        f"version={widget_ver}, required_version={req_ver} (<= 4.0)"
    )


def check_no_cert_leaks(files_map):
    for name in files_map:
        lower = name.lower()
        base = os.path.basename(lower)
        if base.startswith("."):
            fail(f"hidden file found in package: {name}")
        if base in FORBIDDEN_NAMES:
            fail(f"forbidden file found in package: {name}")
        if any(base.endswith(ext) for ext in FORBIDDEN_EXTS):
            fail(f"forbidden extension found in package: {name}")
        if base.startswith("author") and base != "author-signature.xml":
            fail(f"suspicious author file found in package: {name}")

    cert_dir = os.environ.get("COUCH_TIZEN_CERT_DIR") or os.path.join(os.environ.get("HOME") or "", ".config", "couch", "tizen")
    checked_cert_files = 0
    if cert_dir and os.path.isdir(cert_dir):
        pkg_hashes = {hashlib.sha256(data).hexdigest(): fname for fname, data in files_map.items()}
        for entry in os.listdir(cert_dir):
            full = os.path.join(cert_dir, entry)
            if not os.path.isfile(full):
                continue
            checked_cert_files += 1
            for fname in files_map:
                if os.path.basename(fname) == entry:
                    fail(f"cert folder file name leaked into package: {fname}")
            with open(full, "rb") as fh:
                raw = fh.read()
            digest = hashlib.sha256(raw).hexdigest()
            if digest in pkg_hashes:
                fail(f"cert folder file content matched package entry: {pkg_hashes[digest]}")
            if entry == "author.pass":
                secret = raw.strip()
                if len(secret) >= 8:
                    for fname, data in files_map.items():
                        if secret in data:
                            fail(f"author password bytes found inside package entry: {fname}")

    ok(f"no certificate, key, password, or build files leaked into package (checked {checked_cert_files} cert-dir files)")


def verify_cert_chain(certs, label):
    if not certs:
        fail(f"{label}: no X509Certificate found in KeyInfo")
    for idx in range(len(certs) - 1):
        child = certs[idx]
        issuer = certs[idx + 1]
        if child.issuer != issuer.subject:
            fail(f"{label}: cert[{idx}] issuer {child.issuer.rfc4514_string()} != cert[{idx+1}] subject {issuer.subject.rfc4514_string()}")
        pub = issuer.public_key()
        if not isinstance(pub, rsa.RSAPublicKey):
            fail(f"{label}: unsupported issuer key type in cert[{idx+1}]")
        try:
            pub.verify(
                child.signature,
                child.tbs_certificate_bytes,
                padding.PKCS1v15(),
                child.signature_hash_algorithm,
            )
        except Exception as exc:
            fail(f"{label}: cert[{idx}] signature by cert[{idx+1}] failed: {exc}")


def verify_signature(sig_filename, files_map, expected_files, expected_role):
    if sig_filename not in files_map:
        fail(f"{sig_filename} missing from package")

    raw_xml = files_map[sig_filename]
    try:
        dom = minidom.parseString(raw_xml)
    except Exception as exc:
        fail(f"{sig_filename}: invalid XML: {exc}")

    sig_el = dom.documentElement
    if sig_el.localName != "Signature" or sig_el.namespaceURI != DS_NS:
        fail(f"{sig_filename}: root element must be ds:Signature")

    signed_info_nodes = sig_el.getElementsByTagNameNS(DS_NS, "SignedInfo")
    sig_val_nodes = sig_el.getElementsByTagNameNS(DS_NS, "SignatureValue")
    key_info_nodes = sig_el.getElementsByTagNameNS(DS_NS, "KeyInfo")
    if len(signed_info_nodes) != 1 or len(sig_val_nodes) != 1 or len(key_info_nodes) != 1:
        fail(f"{sig_filename}: expected exactly one SignedInfo, SignatureValue, KeyInfo")

    signed_info = signed_info_nodes[0]
    c14n_nodes = signed_info.getElementsByTagNameNS(DS_NS, "CanonicalizationMethod")
    sig_method_nodes = signed_info.getElementsByTagNameNS(DS_NS, "SignatureMethod")
    if len(c14n_nodes) != 1 or len(sig_method_nodes) != 1:
        fail(f"{sig_filename}: missing CanonicalizationMethod or SignatureMethod")

    c14n_alg = c14n_nodes[0].getAttribute("Algorithm")
    if c14n_alg not in (
        "http://www.w3.org/2001/10/xml-exc-c14n#",
        "http://www.w3.org/2006/12/xml-c14n11",
    ):
        fail(f"{sig_filename}: unsupported CanonicalizationMethod {c14n_alg!r}")

    sig_alg_uri = sig_method_nodes[0].getAttribute("Algorithm")
    if sig_alg_uri not in SIG_ALGS:
        fail(f"{sig_filename}: unsupported SignatureMethod {sig_alg_uri!r}")
    sig_alg_name, sig_hash_alg = SIG_ALGS[sig_alg_uri]

    # Check Role and Profile inside #prop Object.
    prop_obj = None
    for obj in sig_el.getElementsByTagNameNS(DS_NS, "Object"):
        if obj.getAttribute("Id") == "prop":
            prop_obj = obj
            break
    if prop_obj is None:
        fail(f"{sig_filename}: missing <Object Id=\"prop\">")

    roles = [el.getAttribute("URI") for el in prop_obj.getElementsByTagNameNS(DSP_NS, "Role")]
    profiles = [el.getAttribute("URI") for el in prop_obj.getElementsByTagNameNS(DSP_NS, "Profile")]
    if expected_role not in roles:
        fail(f"{sig_filename}: missing expected dsp:Role {expected_role!r}, got {roles!r}")
    if "http://www.w3.org/ns/widgets-digsig#profile" not in profiles:
        fail(f"{sig_filename}: missing widgets-digsig profile property")

    # Verify every Reference digest and file coverage.
    seen_files = set()
    saw_prop = False
    ref_nodes = signed_info.getElementsByTagNameNS(DS_NS, "Reference")
    for ref in ref_nodes:
        uri = ref.getAttribute("URI")
        dm_nodes = ref.getElementsByTagNameNS(DS_NS, "DigestMethod")
        dv_nodes = ref.getElementsByTagNameNS(DS_NS, "DigestValue")
        if len(dm_nodes) != 1 or len(dv_nodes) != 1:
            fail(f"{sig_filename}: malformed Reference URI={uri!r}")
        dm_uri = dm_nodes[0].getAttribute("Algorithm")
        if dm_uri not in DIGEST_ALGS:
            fail(f"{sig_filename}: unsupported DigestMethod {dm_uri!r} for URI={uri!r}")
        _, hash_fn = DIGEST_ALGS[dm_uri]
        expected_b64 = "".join(
            n.data for n in dv_nodes[0].childNodes if n.nodeType in (n.TEXT_NODE, n.CDATA_SECTION_NODE)
        )
        expected_b64 = re.sub(r"\s+", "", expected_b64)

        if uri == "#prop":
            if saw_prop:
                fail(f"{sig_filename}: duplicate #prop reference")
            saw_prop = True
            transforms = ref.getElementsByTagNameNS(DS_NS, "Transform")
            use_exc = any(
                t.getAttribute("Algorithm") == "http://www.w3.org/2001/10/xml-exc-c14n#"
                for t in transforms
            )
            prop_c14n = canonicalize_node(prop_obj, exclusive=use_exc).encode("utf-8")
            actual_b64 = base64.b64encode(hash_fn(prop_c14n).digest()).decode("ascii")
            if actual_b64 != expected_b64:
                fail(f"{sig_filename}: #prop digest mismatch (expected {expected_b64}, got {actual_b64})")
        else:
            decoded_path = urllib.parse.unquote(uri)
            if decoded_path in seen_files:
                fail(f"{sig_filename}: duplicate Reference for {decoded_path!r}")
            if decoded_path not in files_map:
                fail(f"{sig_filename}: Reference points to missing file {decoded_path!r} (URI={uri!r})")
            seen_files.add(decoded_path)
            actual_b64 = base64.b64encode(hash_fn(files_map[decoded_path]).digest()).decode("ascii")
            if actual_b64 != expected_b64:
                fail(f"{sig_filename}: digest mismatch for {decoded_path!r} (expected {expected_b64}, got {actual_b64})")

    if not saw_prop:
        fail(f"{sig_filename}: missing #prop Reference")

    missing = sorted(expected_files - seen_files)
    extra = sorted(seen_files - expected_files)
    if missing:
        fail(f"{sig_filename}: missing package files in signature: {missing}")
    if extra:
        fail(f"{sig_filename}: unexpected files in signature: {extra}")

    # Load certificates from KeyInfo and verify chain.
    cert_nodes = key_info_nodes[0].getElementsByTagNameNS(DS_NS, "X509Certificate")
    certs = []
    for cn in cert_nodes:
        b64_text = "".join(
            n.data for n in cn.childNodes if n.nodeType in (n.TEXT_NODE, n.CDATA_SECTION_NODE)
        )
        der = base64.b64decode(re.sub(r"\s+", "", b64_text))
        certs.append(x509.load_der_x509_certificate(der))
    verify_cert_chain(certs, sig_filename)

    # Verify cryptographic signature over canonicalized SignedInfo.
    use_exc_si = c14n_alg == "http://www.w3.org/2001/10/xml-exc-c14n#"
    signed_info_c14n = canonicalize_node(signed_info, exclusive=use_exc_si).encode("utf-8")
    sig_b64 = "".join(
        n.data for n in sig_val_nodes[0].childNodes if n.nodeType in (n.TEXT_NODE, n.CDATA_SECTION_NODE)
    )
    sig_bytes = base64.b64decode(re.sub(r"\s+", "", sig_b64))

    leaf = certs[0]
    pub = leaf.public_key()
    if not isinstance(pub, rsa.RSAPublicKey):
        fail(f"{sig_filename}: leaf certificate does not contain an RSA public key")
    try:
        pub.verify(sig_bytes, signed_info_c14n, padding.PKCS1v15(), sig_hash_alg)
    except Exception as exc:
        fail(f"{sig_filename}: cryptographic signature verification failed: {exc}")

    ok(
        f"{sig_filename} verified ({sig_alg_name}, {len(seen_files)} file digests + #prop, "
        f"chain={len(certs)} certs, subject='{leaf.subject.rfc4514_string()}')"
    )


def main():
    wgt_path = sys.argv[1]
    if not os.path.isfile(wgt_path):
        fail(f"file not found: {wgt_path}")

    try:
        zf = zipfile.ZipFile(wgt_path, "r")
    except zipfile.BadZipFile as exc:
        fail(f"not a valid zip/.wgt archive: {exc}")

    files_map = {}
    with zf:
        bad = zf.testzip()
        if bad is not None:
            fail(f"corrupt zip member: {bad}")
        for info in zf.infolist():
            name = info.filename
            if name.startswith("/") or ".." in name.split("/"):
                fail(f"unsafe path in zip: {name!r}")
            if info.is_dir():
                continue
            if name in files_map:
                fail(f"duplicate zip entry: {name!r}")
            files_map[name] = zf.read(info)

    ok(f"archive readable: {wgt_path} ({len(files_map)} files)")
    check_config_xml(zf, files_map)
    check_no_cert_leaks(files_map)

    all_files = set(files_map.keys())
    dist_sig_files = {f for f in all_files if re.fullmatch(r"signature[1-9]\d*\.xml", f)}
    author_expected = all_files - dist_sig_files - {"author-signature.xml"}
    dist_expected = all_files - dist_sig_files

    verify_signature(
        "author-signature.xml",
        files_map,
        author_expected,
        "http://www.w3.org/ns/widgets-digsig#role-author",
    )
    verify_signature(
        "signature1.xml",
        files_map,
        dist_expected,
        "http://www.w3.org/ns/widgets-digsig#role-distributor",
    )

    print("PASS: package is valid, complete, and cryptographically verified.")


if __name__ == "__main__":
    main()
PY
