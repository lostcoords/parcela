"""Offline review of GitHub REST pull request metadata. Never check out or run a PR."""
import argparse
import json
import re
import sys


def inspect(pr, *, repo, author, number, base):
    """Return only validated identifiers. The caller supplies policy independently."""
    def check(condition, reason):
        if not condition:
            raise ValueError(reason)

    def identifier(obj, name, expected):
        value = obj[name]
        check(type(value) is int and value > 0 and value == expected, "unexpected identity")
        return value

    def commit(ref):
        sha = ref["sha"]
        check(isinstance(sha, str) and re.fullmatch(r"[0-9a-f]{40}", sha)
              and sha != "0" * 40, "invalid commit")
        return sha

    check(pr["state"] == "open" and pr["draft"] is False, "closed or draft")
    target, source = pr["base"], pr["head"]
    identifier(target["repo"], "id", repo)
    check(target["ref"] == base, "unexpected target branch")
    check(isinstance(source["repo"], dict), "source unavailable")
    identifier(source["repo"], "id", repo)
    return {
        "repository_id": repo,
        "number": identifier(pr, "number", number),
        "author_id": identifier(pr["user"], "id", author),
        "base_ref": base,
        "base_sha": commit(target),
        "head_sha": commit(source),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo-id", required=True, type=int)
    parser.add_argument("--author-id", required=True, type=int)
    parser.add_argument("--number", required=True, type=int)
    parser.add_argument("--base", required=True)
    parser.add_argument("--previous", type=argparse.FileType("r"),
                        help="Compare against a saved inspection from the trusted reviewer")
    args = parser.parse_args()
    try:
        raw = sys.stdin.buffer.read(2**20 + 1)
        if len(raw) > 2**20:
            raise ValueError("response too large")
        identity = inspect(json.loads(raw), repo=args.repo_id, author=args.author_id,
                           number=args.number, base=args.base)
        if args.previous:
            previous = json.load(args.previous)
            if previous["identity"] != identity:
                raise ValueError("review changed")
    except (KeyError, TypeError, ValueError, RecursionError, OSError):
        # Neither API response text nor attacker-chosen strings belong in the terminal.
        print("No match. Check the request, policy and commit IDs before reviewing again.",
              file=sys.stderr)
        return 1
    print(json.dumps({"identity": identity, "execution": "disabled"}, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
