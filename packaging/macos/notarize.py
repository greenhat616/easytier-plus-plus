"""Submit a signed PKG once and poll only its submission ID."""

import json
import os
import re
import subprocess
import sys
from time import monotonic, sleep

transient = re.compile(
    r"NSURLErrorDomain.*?-(?:1001|1003|1004|1005|1006|1009)\b|"
    r"timed?\s*out|offline|network|connection (?:reset|lost|refused)|"
    r"ECONNRESET|ETIMEDOUT|ENETUNREACH|EHOSTUNREACH|temporary failure|"
    r"could not (?:connect|resolve)|\b(?:408|429|500|502|503|504)\b",
    re.I,
)


def call(action, target, timeout):
    args = [
        "xcrun", "notarytool", action, target,
        "--key", os.environ["ETD_NOTARY_KEY"],
        "--key-id", os.environ["APPLE_API_KEY_ID"],
        "--issuer", os.environ["APPLE_API_ISSUER_ID"],
    ]
    if action == "submit":
        args.append("--no-wait")
    if action != "log":
        args.extend(["--output-format", "json"])
    # Never log the command line, raw transport errors or subprocess exceptions.
    try:
        result = subprocess.run(args, capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None
    if result.returncode:
        if result.returncode == 124 or transient.search(result.stderr.decode(errors="replace")):
            return None
        raise ValueError("notarytool failed")
    data = json.loads(result.stdout)
    if not isinstance(data, dict):
        raise ValueError("invalid response")
    return data


def diagnostic(submission, deadline):
    for pause in (0, 2, 4):
        if deadline - monotonic() <= pause:
            break
        sleep(pause)
        try:
            log = call("log", submission, min(8, deadline - monotonic()))
        except (OSError, ValueError):
            continue
        if log is not None:
            # Restrict diagnostics to package issues, excluding transport metadata.
            issues = log.get("issues") or []
            report = json.dumps({"issues": [
                {k: issue.get(k) for k in ("severity", "code", "path", "message")}
                for issue in issues if isinstance(issue, dict)
            ]})
            for name in ("APPLE_API_KEY_ID", "APPLE_API_ISSUER_ID", "ETD_NOTARY_KEY"):
                report = report.replace(json.dumps(os.environ[name])[1:-1], "***")
            print(report)
            return
    print("::warning::No notarization log available")


def notarize(package):
    deadline = monotonic() + 120 * 60
    try:
        result = call("submit", package, 15 * 60)
        submission = str((result or {}).get("id")).lower()
        if not re.fullmatch(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}", submission):
            raise ValueError("invalid submission ID")
    except (OSError, ValueError):
        sys.exit("::error::Cannot confirm PKG submission")
    print(f"macOS PKG submission {submission}")

    # Reserve the last 30 seconds for diagnostics, including after a hung lookup.
    delay = 5
    try:
        while (remaining := deadline - monotonic() - 30) > 0:
            info = call("info", submission, min(30, remaining))
            if info is None:
                print("::warning::Transient notarytool failure. Retrying status lookup.")
            else:
                if str(info.get("id")).lower() != submission:
                    raise ValueError("submission ID mismatch")
                status = info.get("status")
                if status == "Accepted":
                    print("macOS PKG notarization accepted")
                    return
                if status != "In Progress":
                    break
            sleep(max(0, min(delay, deadline - monotonic() - 30)))
            delay = min(delay * 2, 60)
    except (OSError, ValueError):
        print("::error::Cannot verify notarization response")
    diagnostic(submission, deadline)
    sys.exit(f"::error::PKG submission {submission} was not confirmed Accepted")


if __name__ == "__main__":
    notarize(sys.argv[1])
