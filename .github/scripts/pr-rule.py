#!/usr/bin/env python3
"""The PR rule (.github/workflows/pr-rule.yml): the description names an issue or says why there
is none, and neither it nor a commit message has a closing keyword with an issue. Reads both
through the API, so that a re-run judges the current text."""

import json
import os
import re
import sys
import urllib.request

import pr_text


def get(path):
    req = urllib.request.Request(
        f"{os.environ['API']}/repos/{os.environ['REPO']}/pulls/{os.environ['NUMBER']}{path}",
        headers={
            "Authorization": f"Bearer {os.environ['GH_TOKEN']}",
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": "2022-11-28",
        },
    )
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.load(r)


CLOSING = re.compile(
    r"\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\b(?::[ \t]*|[ \t]+)" + pr_text.REF, re.I
)


def closing_keywords(text, messages):
    """Where a closing keyword names an issue: in the visible text, in `messages` (sha, text)."""
    found = []
    # An example in inline code (`Fixes #123`) closes nothing.
    m = CLOSING.search(re.sub(r"`[^`\n]*`", "", text))
    if m:
        found.append(f"the description: {m.group(0)}")
    for sha, message in messages:
        m = CLOSING.search(message)
        if m:
            found.append(f"commit {sha}: {m.group(0)}")
    return found


def main():
    text = pr_text.visible(get("").get("body"))
    messages = []
    page = 1
    while True:
        commits = get(f"/commits?per_page=100&page={page}")
        messages += [(c["sha"][:7], c["commit"]["message"]) for c in commits]
        if len(commits) < 100:
            break
        page += 1

    found = closing_keywords(text, messages)
    if found:
        print("::error title=PR rule::A closing keyword names an issue.")
        print("Closing keywords are not used here:")
        for f in found:
            print(f"  {f}")
        print("""
Name the issue with a line such as

  Part of #123

The maintainers link the issue in the Development section when the work is done.
Edit the description, or reword the commit messages and push again.""")
        sys.exit(1)

    issue = pr_text.names_issue(text)
    if issue or pr_text.says_no_issue(text):
        print("The description names its issue" if issue else "The description says why there is no issue")
        sys.exit(0)

    print("::error title=PR rule::The description names no issue.")
    print("""
Every pull request names the issue it belongs to. Add a line to the description:

  Part of #123

Please don't use closing keywords such as Closes or Fixes: the maintainers decide when
an issue is done and link it in the Development section.

For a small fix such as a typo, give the reason instead, on its own line:

  no issue: <reason>

Editing the description runs this check again by itself.""")
    sys.exit(1)


if __name__ == "__main__":
    main()
