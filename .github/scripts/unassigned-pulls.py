#!/usr/bin/env python3
"""Closes a pull request from outside that names no issue, or whose author is not assigned to
one it names, and opens it again once that is so (.github/workflows/unassigned-pulls.yml).

Every run judges what GitHub says now, not what the event said, so the order of events does not
matter. The event only says where to look:

  pull_request_target opened, reopened   judge the pull request, close it if it fails
  pull_request_target edited             judge a closed one again, open it if it passes
  issues assigned                        the same for the closed ones of the person assigned
  workflow_dispatch                      judge one pull request by hand, either way

LABEL marks what this script closed. Only a pull request with it that a bot closed last opens
again, never one that a person closed. To keep one closed for good, take the label off.

A release (`no issue: release`) comes from somebody with write access. From others that line
counts for nothing.

Not closed: those of people with write access and of bots, those made before the switch, and
one that somebody with write access opened again.

SINCE is the switch: the time from which on pull requests are closed, such as
2027-01-02T00:00:00Z. Without it (or with anything else) an event ends before any request to
GitHub, and a run by hand changes nothing and says what it would do.

The text of a pull request is only ever read as data from the API. Whatever goes wrong with one
is logged and fails the run, and the pull request is left, or put back, as it was."""

import json
import os
import sys
import time
import traceback
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime, timezone

import pr_text

LABEL = "waiting for assignment"

# How many of the issues that a description names are looked up. Anybody can name thousands, and
# the token has 1,000 calls an hour for all workflows of the repository.
ISSUES = 10

NO_ISSUE = """@{login} Thank you for the pull request. I close pull requests automatically when they name no issue, so that a change is planned before somebody puts work into it. This is not a judgement of your change. Please open an issue, or comment on one that exists, and say that you would like to take it. If I assign it to you and you name it in the description here (`Part of #123`), this pull request opens again by itself.

A small fix such as a typo needs no issue: add a line `no issue: <reason>` to the description instead."""

NOT_ASSIGNED = """@{login} Thank you for the pull request. I close pull requests automatically when their author is not assigned to the issue, so that two people do not work on the same thing. This is not a judgement of your change. Please comment on the issue that you would like to take it. If I assign it to you, this pull request opens again by itself."""

CANNOT_REOPEN = """@{login} Nothing is missing any more, but GitHub does not let me open this pull request again. That happens when its branch was deleted or force-pushed after it was closed. Please open a new pull request with the same description. I am sorry for the extra step."""

OPEN_AGAIN = """@{login} {why}, so this pull request is open again. The checks start once I approve them, and then I review it. There is nothing more you need to do for now."""

WHY_ASSIGNED = "You are assigned to the issue now"

WHY_NO_ISSUE = "The description now says why this small fix needs no issue"


class Refused(Exception):
    """GitHub answered 422: it does not do that."""


class GitHub:
    """The calls to the API that this needs, on one repository."""

    def __init__(self, api, repo, token):
        self.base, self.repo, self.token = f"{api}/repos/{repo}", repo, token

    def call(self, method, path, data=None):
        req = urllib.request.Request(
            self.base + path,
            method=method,
            data=None if data is None else json.dumps(data).encode(),
            headers={
                "Authorization": f"Bearer {self.token}",
                "Accept": "application/vnd.github+json",
                "Content-Type": "application/json",
                "X-GitHub-Api-Version": "2022-11-28",
            },
        )
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            if e.code == 422:
                raise Refused(e.read().decode(errors="replace")) from e
            raise

    def every(self, path):
        page, found = 1, []
        while True:
            some = self.call("GET", f"{path}{'&' if '?' in path else '?'}per_page=100&page={page}")
            found += some
            if len(some) < 100:
                return found
            page += 1

    def pull(self, number):
        return self.call("GET", f"/pulls/{number}")

    def assignees(self, number):
        """The logins assigned to issue `number`; None: there is no such issue."""
        try:
            issue = self.call("GET", f"/issues/{number}")
        except urllib.error.HTTPError as e:
            if e.code in (404, 410):
                return None
            raise
        if "pull_request" in issue:
            return None
        return [a["login"] for a in issue["assignees"]]

    def may_write(self, login):
        try:
            path = f"/collaborators/{urllib.parse.quote(login, safe='')}/permission"
            return self.call("GET", path)["permission"] in ("admin", "write")
        except urllib.error.HTTPError as e:
            if e.code == 404:
                return False
            raise

    def closed_by_bot(self, number):
        by = self.call("GET", f"/issues/{number}")["closed_by"]
        return by is not None and by["type"] == "Bot"

    def reopened_by(self, number):
        """Who opened the pull request again, so far."""
        events = self.every(f"/issues/{number}/events")
        return [e["actor"] for e in events if e["event"] == "reopened" and e.get("actor")]

    def closed_with_label(self, login):
        """The numbers of the closed pull requests of `login` that carry the label."""
        query = urllib.parse.urlencode({"state": "closed", "creator": login, "labels": LABEL})
        return [i["number"] for i in self.every(f"/issues?{query}") if "pull_request" in i]

    def set_state(self, number, state):
        self.call("PATCH", f"/pulls/{number}", {"state": state})

    def add_label(self, number):
        self.call("POST", f"/issues/{number}/labels", {"labels": [LABEL]})

    def remove_label(self, number):
        """Whether it was there."""
        try:
            self.call("DELETE", f"/issues/{number}/labels/{urllib.parse.quote(LABEL)}")
        except urllib.error.HTTPError as e:
            if e.code != 404:
                raise
            return False
        return True

    def comment(self, number, text):
        self.call("POST", f"/issues/{number}/comments", {"body": text})


def at(text):
    """A time as the API writes it; None when it is none."""
    try:
        t = datetime.fromisoformat((text or "").strip().replace("Z", "+00:00"))
    except ValueError:
        return None
    return t if t.tzinfo else t.replace(tzinfo=timezone.utc)


def has_label(pull):
    return any(label["name"] == LABEL for label in pull["labels"])


class Rule:
    def __init__(self, github, since, say=print, wait=lambda: time.sleep(5)):
        self.github, self.since, self.say, self.wait = github, since, say, wait
        # Whether anything is changed, or only said.
        self.acts = since is not None

    def needs_no_issue(self, pull):
        """Whether the description has a reason that counts. A release is one of maintainers only."""
        reasons = pr_text.reasons(pr_text.visible(pull["body"]))
        if any(not pr_text.is_release(reason) for reason in reasons):
            return True
        return bool(reasons) and self.github.may_write(pull["user"]["login"])

    def missing(self, pull):
        """What the pull request lacks, as the comment that says so; None: nothing."""
        text = pr_text.visible(pull["body"])
        if self.needs_no_issue(pull):
            return None
        if not pr_text.names_issue(text):
            return NO_ISSUE
        author = pull["user"]["login"].lower()
        for number in pr_text.issues_of(text, self.github.repo, ISSUES):
            if author in [a.lower() for a in self.github.assignees(number) or []]:
                return None
        return NOT_ASSIGNED

    def exempt(self, pull):
        """Why the pull request is not closed whatever it lacks; None: it is."""
        if pull["user"]["type"] == "Bot":
            return "its author is a bot"
        if self.since and at(pull["created_at"]) < self.since:
            return "it is older than the switch"
        if self.github.may_write(pull["user"]["login"]):
            return "its author has write access"
        for actor in self.github.reopened_by(pull["number"]):
            if actor["type"] != "Bot" and self.github.may_write(actor["login"]):
                return f"{actor['login']} opened it again"
        return None

    def judge_open(self, number, force=False):
        """An open pull request: closed if it lacks something."""
        pull = self.github.pull(number)
        if pull["state"] != "open":
            return self.say(f"#{number} is not open")
        missing = self.missing(pull)
        why = None if missing is None or force else self.exempt(pull)
        if missing is None or why:
            self.say(f"#{number} stays open: {why or 'nothing is missing'}")
            if has_label(pull):
                self.say(f"#{number}: the label goes")
                if self.acts:
                    self.github.remove_label(number)
            return
        name = "names no issue" if missing is NO_ISSUE else "its author is not assigned"
        self.say(f"#{number} {'is closed' if self.acts else 'would be closed'}: {name}")
        if not self.acts:
            return
        # The label first: closed without it, nothing would open the pull request again. The
        # comment last: it says that the pull request is closed. None is closed without a word.
        try:
            self.github.add_label(number)
            self.github.set_state(number, "closed")
            self.github.comment(number, missing.format(login=pull["user"]["login"]))
        except Exception:
            self.put_back(number)
            raise
        # Assigned or edited meanwhile: that event found the pull request still open.
        self.wait()
        self.judge_closed(number)

    def put_back(self, number):
        """Closing failed half way: open and without the label. One that cannot be opened keeps the
        label, so that it can open later."""
        self.say(f"#{number} could not be closed as it should: put back")
        try:
            self.github.set_state(number, "open")
            self.github.remove_label(number)
        except Exception:
            self.say(traceback.format_exc())

    def judge_closed(self, number):
        """A closed pull request with the label: opened again if it lacks nothing any more."""
        pull = self.github.pull(number)
        if pull["state"] == "open" or pull["merged"] or not has_label(pull):
            return self.say(f"#{number} is left alone: open, merged or without the label")
        if not self.github.closed_by_bot(number):
            return self.say(f"#{number} is left alone: a person closed it")
        if self.missing(pull) is not None:
            return self.say(f"#{number} stays closed")
        self.say(f"#{number} {'opens' if self.acts else 'would open'} again")
        if not self.acts:
            return
        try:
            self.github.set_state(number, "open")
        except Refused as e:
            # Another run may have opened it just now.
            if self.github.pull(number)["state"] != "open":
                self.say(f"GitHub refuses: {e}")
                # Said once: without the label it is not tried again.
                self.github.remove_label(number)
                self.github.comment(number, CANNOT_REOPEN.format(login=pull["user"]["login"]))
                return
        # Two runs can come here at once (assigned and edited): the one that takes the label off
        # says it. The pull request is open by now, and stays so if the comment fails.
        if self.github.remove_label(number):
            why = WHY_NO_ISSUE if self.needs_no_issue(pull) else WHY_ASSIGNED
            self.github.comment(number, OPEN_AGAIN.format(login=pull["user"]["login"], why=why))

    def assigned(self, login):
        failed = []
        for number in self.github.closed_with_label(login):
            try:
                self.judge_closed(number)
            except Exception:
                # The others are judged all the same.
                self.say(traceback.format_exc())
                failed.append(number)
        if failed:
            raise SystemExit(f"not judged: {failed}")

    def by_hand(self, number, force):
        """`force`: also while switched off, and whoever its author is among those with write
        access. A pull request from outside is never forced."""
        pull = self.github.pull(number)
        if force:
            if not self.github.may_write(pull["user"]["login"]):
                raise SystemExit(f"#{number} is from outside: force is for trials with our own")
            self.acts = True
        if pull["state"] == "open":
            self.judge_open(number, force)
        else:
            self.judge_closed(number)


def run(rule, name, event):
    if not rule.acts:
        if name != "workflow_dispatch":
            return rule.say("Switched off: nothing is looked at")
        rule.say("Switched off: without force this only says what would happen")
    if name == "pull_request_target":
        number = event["pull_request"]["number"]
        if event["action"] == "edited":
            rule.judge_closed(number)
        else:
            rule.judge_open(number)
    elif name == "issues":
        rule.assigned(event["assignee"]["login"])
    elif name == "workflow_dispatch":
        rule.by_hand(int(event["inputs"]["pull"]), str(event["inputs"]["force"]).lower() == "true")
    else:
        raise SystemExit(f"not an event of this script: {name}")


def main():
    since = at(os.environ.get("SINCE"))
    if os.environ.get("SINCE") and since is None:
        print("::warning::The switch is not a time such as 2027-01-02T00:00:00Z: off")
    with open(os.environ["GITHUB_EVENT_PATH"], encoding="utf-8") as f:
        event = json.load(f)
    github = GitHub(os.environ["API"], os.environ["REPO"], os.environ["GH_TOKEN"])
    run(Rule(github, since), os.environ["GITHUB_EVENT_NAME"], event)


if __name__ == "__main__":
    sys.exit(main())
