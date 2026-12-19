#!/usr/bin/env python3
"""Verify (by default) or promote the one reviewed, existing Shell release draft."""
import hashlib
import json
import os
import re
import sys
import urllib.error
import urllib.parse
import urllib.request

REPO = "native-rs/shell"
TAG = "v0.1.2"
TITLE = "Shell 0.1.2"
PREVIOUS = "v0.1.1"
COMMIT = "cd804ada0594fdaa9b4719765e9ecaa10e5ecf0d"
# Fingerprint of the untagged GitHub draft URL suffix. It identifies this
# specific draft without treating any other draft with the same tag as eligible.
DRAFT_FINGERPRINT = "269706c17984d57ca2af9d05d060fbf214784d26f3e626bfa33f5c0212ee8786"
APPROVAL_PATH = "release-approvals/shell-v0.1.2.json"
RUN = 50466211152
PACKAGE = 17301646824
PACKAGE_DIGEST = "a058ab064eba4c10eab96c0d9b447af5bdfbab5be4c98402825716338b24c696"
ASSETS = {
    "ShellSetup-0.1.2-x64.exe": (
        5798538, "6a051008861aea057ac462405972177c6a20c005dada747bd500ba88d009e317"
    ),
    "SHA256SUMS.txt": (
        92, "2c0f73a6f7c5c843b32ad4b399d4f79b39fd3ff9d9f209f1b3a7c81787f6819b"
    ),
}


class ReleaseCheckError(Exception):
    pass


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def require(condition, message):
    if not condition:
        raise ReleaseCheckError(message)


def api(path, body=None, *, allowed_404=False, public=False):
    headers = {
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "native-rs-shell-release-check",
    }
    if not public:
        token = os.environ.get("GH_TOKEN")
        require(bool(token), "GitHub Actions token unavailable.")
        headers["Authorization"] = "Bearer " + token
    if body is not None:
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(
        f"https://api.github.com/repos/{REPO}/{path}",
        data=json.dumps(body).encode() if body is not None else None,
        method="PATCH" if body is not None else "GET",
        headers=headers,
    )
    try:
        # Never pass the runner's token to a redirected host.
        with urllib.request.build_opener(NoRedirect()).open(req, timeout=20) as res:
            return json.load(res)
    except urllib.error.HTTPError as exc:
        if exc.code == 404 and allowed_404:
            return None
        raise ReleaseCheckError(f"GitHub API {exc.code}: {req.method} {path}") from None


def assets_match(release):
    assets = release.get("assets", [])
    require(len(assets) == len(ASSETS), "Unexpected number of release assets.")
    actual = {
        a["name"]: (a["size"], a["digest"], a["state"])
        for a in assets
    }
    expected = {name: (size, f"sha256:{digest}", "uploaded")
                for name, (size, digest) in ASSETS.items()}
    require(actual == expected, "The draft asset names, lengths or SHA-256 digests changed.")


def exact_draft(release):
    url = urllib.parse.urlsplit(release.get("html_url", ""))
    suffix = url.path.rsplit("/", 1)[-1]
    return (
        url.scheme == "https"
        and url.netloc == "github.com"
        and url.path.startswith(f"/{REPO}/releases/")
        and re.fullmatch(r"untagged-[0-9a-f]{20}", suffix) is not None
        and hashlib.sha256(suffix.encode("ascii")).hexdigest() == DRAFT_FINGERPRINT
    )


def check_draft(release):
    require(exact_draft(release), "The release ID is not the reviewed GitHub draft.")
    require(type(release.get("id")) is int and release["id"] > 0, "Invalid GitHub release ID.")
    require(release.get("draft") is True and release.get("prerelease") is False,
            "The reviewed draft is no longer a normal unpublished release.")
    require(release.get("tag_name") == TAG and release.get("name") == TITLE,
            "The reviewed draft's tag or title changed.")
    target = release.get("target_commitish", "")
    require(re.fullmatch(r"[0-9a-f]{7,40}", target) is not None and COMMIT.startswith(target),
            "The draft target is not the reviewed commit.")
    assets_match(release)
    require(api(f"commits/{target}").get("sha") == COMMIT,
            "The immutable draft target did not resolve to the reviewed SHA.")


def check_ci():
    run = api(f"actions/runs/{RUN}")
    require(run.get("head_sha") == COMMIT and run.get("event") == "push"
            and run.get("path") == ".github/workflows/shell-setup.yml"
            and run.get("status") == "completed" and run.get("conclusion") == "success",
            "The exact Windows setup/upgrade run did not pass.")
    jobs = api(f"actions/runs/{RUN}/jobs").get("jobs", [])
    required = {
        "Cancel, install, exercise Start and windows, disable, reopen, remove",
        "Upgrade the genuine public 0.1.1 package and verify rollback in place",
    }
    require(any(j.get("name") == "setup" and j.get("conclusion") == "success"
                and required <= {s.get("name") for s in j.get("steps", [])
                                 if s.get("conclusion") == "success"} for j in jobs),
            "The actual Windows fresh install and rollback/upgrade steps must both pass.")
    artifact = api(f"actions/artifacts/{PACKAGE}")
    require(
        artifact.get("id") == PACKAGE
        and artifact.get("expired") is False
        and artifact.get("workflow_run", {}).get("id") == RUN
        and artifact.get("workflow_run", {}).get("head_sha") == COMMIT
        and artifact.get("digest") == f"sha256:{PACKAGE_DIGEST}",
        "The verified package artifact no longer matches.",
    )


def verify_no_conflict():
    require(api(f"git/ref/tags/{TAG}", allowed_404=True) is None,
            f"{TAG} already exists. This workflow never changes or replaces an existing tag.")
    require(api("releases/latest", public=True).get("tag_name") == PREVIOUS,
            "The public Latest changed. Stop before replacing or superseding someone else's release.")


def marker_confirmation():
    # The handler is merged without this file. Only a separate, reviewed
    # default-branch push that adds the exact versioned marker can authorize it.
    with open(APPROVAL_PATH, encoding="utf-8") as file:
        marker = json.load(file)
    require(marker == {
        "operation": "promote-existing-draft-as-latest",
        "tag": TAG,
        "source_commit": COMMIT,
        "draft_fingerprint": DRAFT_FINGERPRINT,
        "approved_windows_run": RUN,
        "assets_sha256": {name: digest for name, (_, digest) in ASSETS.items()},
    }, "The separate versioned release marker does not match the reviewed draft.")
    with open(os.environ["GITHUB_EVENT_PATH"], encoding="utf-8") as file:
        push = json.load(file)
    require(all(push.get(flag) is False for flag in ("forced", "created", "deleted")),
            "Forced pushes and ref creation/deletion cannot authorize a release.")
    before, after = push.get("before", ""), push.get("after", "")
    require(all(re.fullmatch(r"[0-9a-f]{40}", x) and x != "0"*40 for x in (before, after))
            and before != after and after == os.environ.get("GITHUB_SHA"),
            "The release marker was not added by an ordinary immutable main push.")
    changed = api(f"compare/{before}...{after}")
    require(changed.get("status") == "ahead"
            and len(changed.get("files", [])) == 1
            and changed["files"][0].get("filename") == APPROVAL_PATH
            and changed["files"][0].get("status") == "added",
            "The approval push must contain only the new versioned release marker.")
    return TAG


def enforce_main_lineage():
    sha = os.environ.get("GITHUB_SHA", "")
    require(re.fullmatch(r"[0-9a-f]{40}", sha) is not None, "Missing immutable main revision.")
    require(api("branches/main").get("commit", {}).get("sha") == sha,
            "The main branch advanced since approval, so no release will be published.")
    compare = api(f"compare/{COMMIT}...{sha}")
    require(compare.get("merge_base_commit", {}).get("sha") == COMMIT
            and compare.get("status") in {"identical", "ahead"},
            "The exact verified release source is not an ancestor of default-branch main.")


def main():
    confirmation = os.environ.get("PUBLISH_CONFIRM_TAG", "")
    require(not confirmation or confirmation == TAG, f"Type {TAG} exactly to publish.")
    require(os.environ.get("GITHUB_REPOSITORY") == REPO,
            "Wrong repository; this cannot publish from a fork.")
    event = os.environ.get("GITHUB_EVENT_NAME")
    require(event in {"workflow_dispatch", "push"}
            and os.environ.get("GITHUB_REF") == "refs/heads/main",
            "Only explicit dispatch or a separate release marker on reviewed main is supported.")
    if event == "push":
        confirmation = marker_confirmation()
    enforce_main_lineage()
    check_ci()
    listed = api("releases?per_page=100")
    matches = [r for r in listed if exact_draft(r)]
    require(len(matches) == 1, "The single reviewed draft is not visible. No new draft will be made.")
    draft_id = matches[0].get("id")
    require(type(draft_id) is int and draft_id > 0, "Invalid GitHub release ID.")
    release_path = f"releases/{draft_id}"
    verified = api(release_path)
    check_draft(verified)
    verify_no_conflict()
    if not confirmation:
        print(f"Read-only verification passed: {TITLE} ({COMMIT}), CI {RUN}, both assets intact.")
        return

    # Restrict the mutation to promoting the existing draft. Never create an
    # alternate release, modify notes, change the target, reupload or amend tags.
    print(f"Promoting the exact verified {TAG} draft once.", flush=True)
    release = api(release_path, {"draft": False, "prerelease": False, "make_latest": "true"})
    require(release.get("id") == verified["id"] and release.get("tag_name") == TAG
            and release.get("draft") is False and release.get("prerelease") is False,
            "Promotion response did not confirm stable publication. Check GitHub manually.")
    assets_match(release)
    require(api(f"commits/{TAG}", public=True).get("sha") == COMMIT,
            "GitHub did not confirm the public exact tag. Check it manually; do not retry.")
    require(api("releases/latest", public=True).get("id") == verified["id"],
            "GitHub did not confirm the public Latest. Check it manually; do not retry.")
    print(f"Published https://github.com/{REPO}/releases/tag/{TAG}")


if __name__ == "__main__":
    try:
        main()
    except (ReleaseCheckError, urllib.error.URLError, KeyError, TypeError, ValueError) as exc:
        sys.exit(f"Release stopped: {exc}")
