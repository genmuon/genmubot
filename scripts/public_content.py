"""Check public Git objects, review text and unpacked release files without logging matches."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
NOREPLY = re.compile(rb"(?:[0-9]+\+)?[^@\s<>]+@users\.noreply\.github\.com|noreply@github\.com")
IDENTITY = re.compile(rb"(?m)^(?:author|committer|tagger) (.*?) <([^<>\n]*)> [0-9]+ [+-]\d{4}$")
CONTACT = re.compile(rb"[\w.+-]{1,64}@[\w.-]{1,200}\.[A-Za-z]{2,}")
HOME = re.compile(rb"(?i)(?:/Users/|(?<![\w-])/home/|[a-z]:[\\/]+Users[\\/]+)([\w.-]{2,})[/\\]")
EXAMPLES = {b"alice", b"builder", b"demo", b"example", b"fixture", b"me", b"owner", b"runner", b"someone", b"test", b"tester", b"you"}
BRANCH = re.compile(rb"(?i)(?:^|/)(?:claude|codex|gemini|copilot)[/-]")
PRIVATE_FILES = re.compile(rb"(?i)(?:^|/)(?:\.claude|\.codex|(?:AGENTS|CLAUDE)\.md|\.env(?:\.(?!example$)[^/]+)?|[^/]+\.(?:p8|p12|pfx|key|pem|mobileprovision|keychain-db)|id_(?:ed25519|rsa))$")
# The literal prefixes also keep scans of large executable sections inexpensive.
RULES = [
    ("private key", b"BEGIN", rb"-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----\s+[A-Za-z0-9+/]{32,}"),
    ("private key data", b"MII", rb"MII[A-Za-z0-9+/]{1,22}(?:BgkqhkiG9w0BAQE|AgEAAoIB|BgcqhkjOPQIB)"),
    ("bot credential", b":", rb"[0-9]{7,12}:[A-Za-z0-9_-]{35}(?![A-Za-z0-9_-])"),
    ("access token", b"gh", rb"gh[pousr]_[a-zA-Z0-9]{30,}"),
    ("access token", b"github_pat_", rb"github_pat_[a-zA-Z0-9_]{40,}"),
    ("API credential", b"sk-", rb"(?<![a-zA-Z0-9_])sk-(?!ssh-|ecdsa-)[a-zA-Z0-9_-]{28,}"),
    ("cloud credential", b"AKIA", rb"\bAKIA[A-Z0-9]{16}\b"),
    ("external workspace", b"claude.ai/", rb"claude\.ai/(?:public/)?artifacts?/[^\s/]+"),
    ("local volume", b"/Volumes/", rb"/Volumes/[^/\\\x00\r\n]{1,255}/(?:AI|Users|home|tmp|work|projects|cargo-target|[\w-]*[Cc]ache)/"),
    ("session reference", b"://", rb"(?:codex|claude)://(?:thread|session|chat)s?/"),
]
RULES = [(label, prefix, re.compile(pattern)) for label, prefix, pattern in RULES]

# Rust can place unrelated string literals back to back in native executables.
# Match only complete sequences from server/src/cli_setup.rs and shared/chat_secrets.rs.
# Depending on string pooling the Slack bot prefix may be stored elsewhere.
# Only the two observed, byte-for-byte table layouts are allowed.
TOKEN_NAMES = (
    b"sk-ant-" b"ANTHROPIC_API_KEY" b"sk-" b"OPENAI_API_KEY"
    b"github_pat_" b"GITHUB_TOKEN" b"glpat-" b"GITLAB_TOKEN"
)
SLACK_AND_CLOUD = b"SLACK_TOKEN" b"xoxp-" b"AWS_ACCESS_KEY_ID" b"GOOGLE_API_KEY" b"ya29"
LOGOUT_PIPEFAIL, LOGOUT_COMMAND = (
    b"sk-" b"logout" b"-o" b"pipefail" b"CODEX_NON_INTERACTIVE",
    b"sk-" b"logout" b"-o" b"-c" b"CODEX_NON_INTERACTIVE",
)
COMPILED_LITERALS = {
    LOGOUT_PIPEFAIL,
    LOGOUT_COMMAND,
    LOGOUT_PIPEFAIL.replace(b"pipefail", b"pipefail-c"),
    TOKEN_NAMES + b"xoxb-" + SLACK_AND_CLOUD,
    TOKEN_NAMES + SLACK_AND_CLOUD,
}


def content(data, *, native=False):
    for label, prefix, pattern in RULES:
        if prefix not in data:
            continue
        if label == "API credential":
            pos = data.find(prefix)
            while pos >= 0:
                match = pattern.match(data, pos)
                if match and not (native and match[0] in COMPILED_LITERALS):
                    return label
                pos = data.find(prefix, pos + len(prefix))
            continue
        if pattern.search(data):
            return label
    if any(x in data for x in (b"/Users/", b"/home/", b"\\Users\\", b"\\users\\")):
        if any(m[1].lower() not in EXAMPLES for m in HOME.finditer(data)):
            return "local profile"
    if b"PRIVATE " in data and b"BEGIN " in data and re.search(
        rb'-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE "[,\s]+"KEY-----', data
    ):
        return "split private key"
    return None


TOOLS = rb"(?:anthropic|chatgpt|claude|codex|copilot|cursor|gemini|openai)"
ATTRIBUTION = re.compile(
    rb"(?im)(?:co-authored-by:[ \t]+[^\n]*" + TOOLS + rb"|generated (?:by|with) \[?" + TOOLS + rb")"
)
SAMPLE = re.compile(rb"(?i)[^@]+@(?:[\w.-]+\.(?:invalid|test|example)|(?:[\w.-]+\.)?example\.(?:com|net|org))")


def metadata(data):
    problem = content(data)
    if problem:
        return problem
    if ATTRIBUTION.search(data):
        return "private workflow attribution"
    if b"@" in data and any(not NOREPLY.fullmatch(m[0]) for m in CONTACT.finditer(data)):
        return "personal email"
    return None


DOCUMENTS = (b".md", b".mdx", b".rst", b".txt", b".yml", b".yaml", b".patch", b".diff")


def contains_contact(data):
    return b"@" in data and any(
        not (NOREPLY.fullmatch(m[0]) or SAMPLE.fullmatch(m[0]) or m[0] == b"codesign@1password.com")
        for m in CONTACT.finditer(data)
    )


def file_issue(name, data, *, native=False):
    if PRIVATE_FILES.search(os.fsencode(name)) or content(os.fsencode(name)):
        return "private file type"
    if b"\x00" not in data:
        if ATTRIBUTION.search(data):
            return "private workflow attribution"
        # Product code and translations contain address examples, provider tests and legal credits.
        # Apply the stricter contact policy to documentation, workflows and source comments.
        if b"@" in data:
            if os.fsencode(name).lower().endswith(DOCUMENTS) and contains_contact(data):
                return "personal email"
            for line in data.splitlines():
                if line.lstrip().startswith((b"//", b"# ", b"/*", b"<!--")) and contains_contact(line):
                    return "personal email"
    return content(data, native=native)


def release_flags(target):
    """Remap compiler source locations without dropping an existing target configuration."""
    flags = os.getenv("CARGO_ENCODED_RUSTFLAGS")
    if flags is None:
        specific = "CARGO_TARGET_" + target.upper().replace("-", "_") + "_RUSTFLAGS"
        flags = "\x1f".join(os.getenv("RUSTFLAGS", os.getenv(specific, "")).split())
    home = Path.home()
    paths = {
        home: "/build/home",
        Path(os.getenv("CARGO_HOME", home / ".cargo")): "/build/cargo",
        Path(os.getenv("RUSTUP_HOME", home / ".rustup")): "/build/rustup",
        Path.cwd(): "/build/source",
        Path(os.getenv("CARGO_TARGET_DIR", "target")): "/build/target",
    }
    for key in ("TMPDIR", "TEMP", "TMP"):
        if os.getenv(key):
            paths.setdefault(Path(os.environ[key]), "/build/tmp")
    # rustc uses the last matching mapping, so put the most specific prefixes last.
    prefixes = {str(p): dest for path, dest in paths.items() for p in (path.absolute(), path.resolve())}
    mapped = [f"--remap-path-prefix={p}={prefixes[p]}" for p in sorted(prefixes, key=len)]
    return "\x1f".join(([flags] if flags else []) + mapped)


def check_directory(folder):
    files = 0
    for path in Path(folder).rglob("*"):
        if path.is_symlink():
            if path.name == "Applications" and os.readlink(path) == "/Applications":
                continue
            raise SystemExit("Unexpected symbolic link in package")
        if not path.is_file():
            continue
        files += 1
        data = path.read_bytes()
        native = data.startswith((b"\xcf\xfa\xed\xfe", b"\x7fELF")) and b"\x00" in data[:256]
        problem = file_issue(path.name, data, native=native)
        if not problem and b"\x00" in data:
            # UTF-16/32 ASCII code units have at most three padding bytes.
            # Keep longer runs as boundaries between unrelated native constants.
            problem = content(data.replace(b"\0" * 4, b"\n").translate(None, b"\0"), native=native)
        if problem:
            raise SystemExit(f"Package rejected ({problem})")
    if not files:
        raise SystemExit("No package files to verify")


def check_review(data):
    pr = data.get("pull_request")
    if not pr:
        return
    ref = pr["head"]["ref"].encode()
    if BRANCH.search(ref) or metadata(ref):
        raise SystemExit("Review branch contains private metadata")
    for field in ("title", "body"):
        if problem := metadata((pr.get(field) or "").encode()):
            raise SystemExit(f"Review {field} rejected ({problem})")


def check_history(tip):
    # A removed file or an amended description can still be reachable from an earlier commit.
    objects = subprocess.check_output(
        ["git", "rev-list", "--objects", "--end-of-options", tip], cwd=ROOT
    ).splitlines()
    # A single blob may have several names. Collect all document references in raw trees.
    documents, contacts = set(), set()
    with subprocess.Popen(
        ["git", "cat-file", "--batch"], cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as git:
        try:
            for record in objects:
                oid, _, name = record.partition(b" ")
                git.stdin.write(oid + b"\n")
                git.stdin.flush()
                _, kind, size = git.stdout.readline().split()
                data = git.stdout.read(int(size))
                if len(data) != int(size) or git.stdout.read(1) != b"\n":
                    raise SystemExit("Incomplete Git object")
                if kind in (b"commit", b"tag"):
                    headers, _, message = data.partition(b"\n\n")
                    people = IDENTITY.findall(headers)
                    if len(people) != (2 if kind == b"commit" else 1) or any(
                        not NOREPLY.fullmatch(email) or metadata(name) for name, email in people
                    ):
                        raise SystemExit(f"Use a public Git identity ({oid[:12].decode()})")
                    issue = metadata(message)
                elif kind == b"blob":
                    issue = file_issue(os.fsdecode(name), data)
                    if not issue and b"\x00" not in data and contains_contact(data):
                        contacts.add(oid)
                elif kind == b"tree":
                    issue = None
                    pos = 0
                    while pos < len(data):
                        end = data.index(b"\0", pos)
                        name = data[pos:end].split(b" ", 1)[1]
                        issue = file_issue(name, b"")
                        if issue:
                            break
                        pos = end + 1 + len(oid) // 2
                        if name.lower().endswith(DOCUMENTS):
                            documents.add(data[end + 1:pos].hex().encode())
                else:
                    raise SystemExit("Unexpected Git object type")
                if issue:
                    raise SystemExit(f"Git object {oid[:12].decode()} rejected ({issue})")
        finally:
            git.stdin.close()
        if git.wait():
            raise SystemExit("Could not read Git history")
    if documents & contacts:
        raise SystemExit("Historical document rejected (personal email)")


def check_push(lines):
    for line in lines:
        _, oid, ref, _ = line.split()
        if not oid.strip(b"0"):
            continue
        if not ref.startswith((b"refs/heads/", b"refs/tags/")) or BRANCH.search(ref) or metadata(ref):
            raise SystemExit("Use a public branch or tag name")
        check_history(oid.decode("ascii"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--package", type=Path)
    modes.add_argument("--rustflags", metavar="TARGET")
    modes.add_argument("--review", type=Path)
    modes.add_argument("--history")
    modes.add_argument("--pre-push", action="store_true")
    args = parser.parse_args()
    if args.rustflags:
        print(release_flags(args.rustflags))
    elif args.package:
        check_directory(args.package)
    elif args.review:
        check_review(json.loads(args.review.read_text(encoding="utf-8")))
    elif args.history:
        check_history(args.history)
    else:
        check_push(sys.stdin.buffer)
