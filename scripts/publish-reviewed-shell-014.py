#!/usr/bin/env python3
"""Stage and publish one reviewed release; never modifies an existing tag or release."""
import hashlib
import io
import json
import os
from pathlib import Path
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile

REPO = "native-rs/shell"
TAG = "v0.1.4"
TITLE = "Shell 0.1.4"
PREVIOUS = "v0.1.3"
BASE = "74ed4946181281c0d05a475614509ad847c22a86"
MERGED = "c2bc77d1a23c9cc2b542c91f23898dfe8a8a7093"
SOURCE = "cc065ae6d811bfa2f9545b80ab51b34936209be3"
TREE = "25830d46b45af0e10332f602043d28737a3b85dc"
SETUP_RUN = 50987784523
CHECK_RUN = 50987791669
ARTIFACT = 17517444484
ARTIFACT_SIZE = 6045164
ARTIFACT_SHA256 = "2a94c8b54e7e08d289a7e3cfbe88f56138407a1aeb9dd590e193ed07b0add0db"
EXE = "ShellSetup-0.1.4-x64.exe"
EXE_SIZE = 6044790
EXE_SHA256 = "11cb30c80b983dcaf3318acfcd00273b39366cc15daa73d57445d12dc38b924f"
SUMS = "SHA256SUMS.txt"
MARKER = "release-approvals/shell-v0.1.4.json"
HANDLER = {
    ".github/workflows/publish-reviewed-shell-014.yml",
    "scripts/publish-reviewed-shell-014.py",
}
VERIFY_REF = "refs/heads/release-approve/shell-v0.1.4"
OLD_ASSETS = {
    "ShellSetup-0.1.3-x64.exe": (
        910871201, 5798478, "sha256:878f5e252be783297125fec84094a4b4862001da010711129cd636696e06f6be"
    ),
    SUMS: (910871352, 92, "sha256:040b38a3cc746a18dbc5496e9f371454139ea3b8bd488da1c1f753529ef6b85e"),
}

class Stop(Exception):
    pass


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def require(ok, message):
    if not ok:
        raise Stop(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def request(url, method="GET", body=None, typ=None, *, auth=True):
    headers = {
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "native-rs-shell-014-reviewed-release",
    }
    if auth:
        token = os.environ.get("GH_TOKEN")
        require(bool(token), "GitHub Actions token unavailable.")
        require(urllib.parse.urlsplit(url).netloc in {"api.github.com", "uploads.github.com"},
                "Only approved GitHub endpoints may receive authentication.")
        headers["Authorization"] = "Bearer " + token
    if typ:
        headers["Content-Type"] = typ
    return urllib.request.Request(url, data=body, method=method, headers=headers)


def api(path, method="GET", payload=None, *, public=False, allow_404=False):
    req = request(f"https://api.github.com/repos/{REPO}/{path}", method,
                  json.dumps(payload).encode() if payload is not None else None,
                  "application/json" if payload is not None else None, auth=not public)
    try:
        # Never pass the runner's credentials to a redirect.
        with urllib.request.build_opener(NoRedirect()).open(req, timeout=30) as res:
            return json.load(res)
    except urllib.error.HTTPError as error:
        if allow_404 and error.code == 404:
            return None
        raise Stop(f"GitHub API {error.code}: {method} {path}. No automatic retry.") from None


def old_intact():
    previous = api(f"releases/tags/{PREVIOUS}", public=True)
    require(previous["id"] == 490061471 and not previous["draft"] and not previous["prerelease"],
            "Previous stable release metadata changed.")
    actual = {a["name"]: (a["id"], a["size"], a["digest"]) for a in previous["assets"]}
    require(actual == OLD_ASSETS, "Previous stable release assets changed.")
    return previous["id"]


def check_state():
    require(api("releases/latest", public=True)["id"] == old_intact(),
            "Latest no longer points at the reviewed previous stable release.")
    require(api(f"git/ref/tags/{TAG}", allow_404=True) is None,
            f"{TAG} already exists. Never amend an existing tag.")
    require(api(f"releases/tags/{TAG}", allow_404=True) is None
            and not any(r.get("tag_name") == TAG for r in api("releases?per_page=100")),
            f"An existing {TAG} release was found. Never amend it.")
    require(api(f"git/commits/{SOURCE}")["tree"]["sha"] == TREE,
            "The reviewed source tree does not match.")
    require(api(f"compare/{BASE}...{SOURCE}")["merge_base_commit"]["sha"] == BASE,
            "The approved original main is not the source ancestor.")


def exact_run(run_id, workflow, event):
    run = api(f"actions/runs/{run_id}")
    require(run["head_sha"] == SOURCE and run["path"] == f".github/workflows/{workflow}"
            and run["event"] == event and run["status"] == "completed"
            and run["conclusion"] == "success", f"Exact required CI run {run_id} did not pass.")


def verify_ci():
    exact_run(SETUP_RUN, "shell-setup.yml", "push")
    exact_run(CHECK_RUN, "check.yml", "pull_request")
    passed = {j["name"]: {s["name"] for s in j["steps"] if s["conclusion"] == "success"}
              for j in api(f"actions/runs/{SETUP_RUN}/jobs")["jobs"]
              if j["conclusion"] == "success"}
    require({"Cancel, install, exercise Start and windows, disable, reopen, remove",
             "Upgrade the genuine public 0.1.1 package and verify rollback in place"}
            <= passed.get("setup", set())
            and all("Genuine published baseline, locked-uninstaller rollback, in-place upgrade and Enter targets"
                    in passed.get(f"current-upgrade-search ({version})", set()) for version in ("0.1.0", "0.1.2", "0.1.3")), "Required installed-app gates are absent.")
    art = api(f"actions/artifacts/{ARTIFACT}")
    require(art["id"] == ARTIFACT and not art["expired"] and art["size_in_bytes"] == ARTIFACT_SIZE
            and art["workflow_run"]["id"] == SETUP_RUN
            and art["workflow_run"]["head_sha"] == SOURCE
            and art["digest"] == f"sha256:{ARTIFACT_SHA256}", "Exact CI artifact did not match.")


def read_exact_package():
    req = request(f"https://api.github.com/repos/{REPO}/actions/artifacts/{ARTIFACT}/zip")
    try:
        with urllib.request.build_opener(NoRedirect()).open(req, timeout=25):
            raise Stop("Expected a time-limited artifact redirect.")
    except urllib.error.HTTPError as error:
        require(error.code == 302, f"Unexpected artifact API reply {error.code}.")
        location = error.headers.get("Location", "")
    dest = urllib.parse.urlsplit(location)
    require(dest.scheme == "https" and dest.hostname and not dest.username and not dest.password
            and dest.port in (None, 443)
            and dest.hostname.endswith((".blob.core.windows.net", ".actions.githubusercontent.com")),
            "Artifact redirect did not use an expected storage host.")
    try:
        # The short-lived URL authorizes this GET. No GitHub token goes with it.
        with urllib.request.build_opener(NoRedirect()).open(location, timeout=30) as res:
            buf = res.read(ARTIFACT_SIZE + 1)
    except urllib.error.URLError:
        raise Stop("Could not retrieve the exact CI archive.") from None
    require(len(buf) == ARTIFACT_SIZE and digest(buf) == ARTIFACT_SHA256,
            "CI archive bytes do not match review.")
    with zipfile.ZipFile(io.BytesIO(buf)) as z:
        require(sorted(z.namelist()) == sorted((EXE, SUMS))
                and z.getinfo(EXE).file_size == EXE_SIZE and z.getinfo(SUMS).file_size == 92,
                "Unexpected payload or lengths in the exact CI archive.")
        files = {f: z.read(f) for f in (EXE, SUMS)}
    require(digest(files[EXE]) == EXE_SHA256 and files[EXE].startswith(b"MZ")
            and files[SUMS].decode("ascii").split() == [EXE_SHA256, EXE],
            "Executable bytes or sidecar contents do not match review.")
    return files


def verify_mode(publish):
    ref = os.environ.get("GITHUB_REF", "")
    sha = os.environ.get("GITHUB_SHA", "")
    require(os.environ.get("GITHUB_REPOSITORY") == REPO and os.environ.get("GITHUB_EVENT_NAME") == "push",
            "Wrong repository or event.")
    require(ref == ("refs/heads/main" if publish else VERIFY_REF), "Wrong branch for this mode.")
    main = api("git/ref/heads/main")["object"]["sha"]
    compare = api(f"compare/{SOURCE}...{sha}")
    require(compare["merge_base_commit"]["sha"] == SOURCE and compare["status"] == "ahead"
            and {f["filename"] for f in compare["files"]} == (HANDLER | ({MARKER} if publish else set()))
            and all(f["status"] == "added" for f in compare["files"]),
            "Only the reviewed publisher (and its approval marker) may follow the source.")
    if not publish:
        require(main == MERGED, "The original main changed before read-only verification.")
        return
    require(main == sha, "Main advanced after the version-specific approval.")
    if not Path(MARKER).exists():
        # A reviewed script alone is never permission to publish.
        raise Stop("No separate version-specific approval marker.")
    marker = json.loads(Path(MARKER).read_text(encoding="utf-8"))
    before = marker.get("reviewed_publisher_commit")
    verify_run = marker.get("read_only_verification_run")
    require(marker == {"operation": "publish-reviewed-ci-artifact-as-latest", "tag": TAG,
                       "source_commit": SOURCE, "setup_run": SETUP_RUN, "artifact": ARTIFACT,
                       "artifact_sha256": ARTIFACT_SHA256, "installer_sha256": EXE_SHA256,
                       "reviewed_publisher_commit": before, "read_only_verification_run": verify_run}
            and isinstance(before, str) and len(before) == 40 and all(c in "0123456789abcdef" for c in before)
            and type(verify_run) is int and verify_run > 0, "Invalid release approval marker.")
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8"))
    require(event["before"] == before and event["after"] == sha
            and all(event.get(f) is False for f in ("forced", "created", "deleted")),
            "Only a separate, ordinary main push adding the marker can activate publication.")
    verification = api(f"actions/runs/{verify_run}")
    require(verification["head_sha"] == before and verification["event"] == "push"
            and verification["head_branch"] == VERIFY_REF.removeprefix("refs/heads/")
            and verification["path"] == ".github/workflows/publish-reviewed-shell-014.yml"
            and verification["status"] == "completed" and verification["conclusion"] == "success",
            "Read-only verification must succeed on the approved handler commit.")
    delta = api(f"compare/{before}...{sha}")
    require(delta["merge_base_commit"]["sha"] == before and delta["ahead_by"] == 1
            and [(f["filename"], f["status"]) for f in delta["files"]] == [(MARKER, "added")],
            "The approval push must add only this one versioned marker.")


def assets_match(release, files):
    assets = release["assets"]
    expect = {name: (len(buf), "sha256:" + digest(buf), "uploaded") for name, buf in files.items()}
    require(len(assets) == len(files)
            and {a["name"]: (a["size"], a["digest"], a["state"]) for a in assets} == expect,
            "Release assets do not match the two reviewed CI files.")


def upload(release_id, name, data):
    query = urllib.parse.urlencode({"name": name})
    url = f"https://uploads.github.com/repos/{REPO}/releases/{release_id}/assets?{query}"
    req = request(url, "POST", data, "application/octet-stream")
    try:
        with urllib.request.build_opener(NoRedirect()).open(req, timeout=60) as res:
            asset = json.load(res)
    except urllib.error.HTTPError as error:
        raise Stop(f"GitHub asset upload {error.code}: {name}. Verify the unpublished draft; no retry.") from None
    require(asset["name"] == name and asset["size"] == len(data)
            and asset["digest"] == "sha256:" + digest(data) and asset["state"] == "uploaded",
            f"GitHub did not acknowledge the exact {name}.")


def main():
    require(len(sys.argv) == 2 and sys.argv[1] in {"verify", "publish"}, "Explicit mode required.")
    publish = sys.argv[1] == "publish"
    if publish and not Path(MARKER).exists():
        print("No version-specific approval marker; publication is disabled.")
        return
    verify_mode(publish)
    check_state()
    verify_ci()
    files = read_exact_package()
    print(f"Verified approved Windows CI {SETUP_RUN} and exact {EXE}: {EXE_SHA256}", flush=True)
    print(f"Exact {SUMS}: {digest(files[SUMS])}", flush=True)
    if not publish:
        print("Read-only verification; no release was created.")
        return
    require(api("git/ref/heads/main")["object"]["sha"] == os.environ["GITHUB_SHA"],
            "Main advanced. Do not start a release.")
    check_state()
    notes = Path("release-notes/v0.1.4.md").read_text(encoding="utf-8")
    print(f"Creating one unpublished draft for {TAG} from exact source {SOURCE}.", flush=True)
    draft = api("releases", "POST", {"tag_name": TAG, "target_commitish": SOURCE, "name": TITLE,
                                     "body": notes, "draft": True, "prerelease": False})
    rid = draft["id"]
    require(type(rid) is int and rid > 0 and draft["tag_name"] == TAG
            and draft["target_commitish"] == SOURCE and draft["draft"] is True
            and draft["prerelease"] is False and not draft["assets"], "Unexpected unpublished draft.")
    print(f"Unpublished GitHub draft ID {rid}.", flush=True)
    for name in (EXE, SUMS):
        upload(rid, name, files[name])
    loaded = api(f"releases/{rid}")
    require(loaded["id"] == rid and loaded["draft"] is True and loaded["tag_name"] == TAG
            and loaded["target_commitish"] == SOURCE and loaded["prerelease"] is False
            and loaded["body"] == notes, "The new draft changed before promotion.")
    assets_match(loaded, files)
    require(api(f"git/ref/tags/{TAG}", allow_404=True) is None
            and api("releases/latest", public=True)["id"] == old_intact()
            and api("git/ref/heads/main")["object"]["sha"] == os.environ["GITHUB_SHA"],
            "A release, tag, or main race was detected; leave the draft unpublished.")
    published = api(f"releases/{rid}", "PATCH", {"draft": False, "prerelease": False, "make_latest": "true"})
    require(published["id"] == rid and published["tag_name"] == TAG and not published["draft"]
            and not published["prerelease"], "Promotion response missing; check publicly and do not retry.")
    assets_match(published, files)
    for _ in range(10):
        public_latest = api("releases/latest", public=True)
        public_tag = api(f"commits/{TAG}", public=True, allow_404=True)
        if public_latest["id"] == rid and public_tag and public_tag["sha"] == SOURCE:
            assets_match(public_latest, files)
            old_intact()
            print(f"Published https://github.com/{REPO}/releases/tag/{TAG}")
            return
        time.sleep(2)
    raise Stop("The new release did not become visible yet; verify publicly, do not retry promotion.")


if __name__ == "__main__":
    try:
        main()
    except (Stop, urllib.error.URLError, KeyError, TypeError, ValueError, zipfile.BadZipFile) as exc:
        sys.exit(f"Release stopped: {exc}")
